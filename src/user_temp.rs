use std::io;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Value {
    pub kind: u32,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub temp: Option<Value>,
    pub tmp: Option<Value>,
}

fn encode(snapshot: &Snapshot) -> Vec<u8> {
    let mut bytes = b"RTMP1".to_vec();
    for value in [&snapshot.temp, &snapshot.tmp] {
        match value {
            None => bytes.push(0),
            Some(value) => {
                bytes.push(1);
                bytes.extend(value.kind.to_le_bytes());
                bytes.extend((value.bytes.len() as u32).to_le_bytes());
                bytes.extend(&value.bytes);
            }
        }
    }
    bytes
}

fn decode(bytes: &[u8]) -> io::Result<Snapshot> {
    use io::{Error, ErrorKind};
    if bytes.len() < 7 || &bytes[..5] != b"RTMP1" {
        return Err(Error::new(ErrorKind::InvalidData, "invalid TEMP snapshot"));
    }
    let mut offset = 5;
    let mut values = Vec::new();
    for _ in 0..2 {
        let present = *bytes
            .get(offset)
            .ok_or_else(|| Error::from(ErrorKind::InvalidData))?;
        offset += 1;
        if present == 0 {
            values.push(None);
            continue;
        }
        if present != 1 || offset + 8 > bytes.len() {
            return Err(Error::from(ErrorKind::InvalidData));
        }
        let kind = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let len = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        offset += 8;
        if len > bytes.len() - offset {
            return Err(Error::from(ErrorKind::InvalidData));
        }
        values.push(Some(Value {
            kind,
            bytes: bytes[offset..offset + len].to_vec(),
        }));
        offset += len;
    }
    if offset != bytes.len() {
        return Err(Error::from(ErrorKind::InvalidData));
    }
    Ok(Snapshot {
        temp: values.remove(0),
        tmp: values.remove(0),
    })
}

trait Store {
    fn read(&mut self, name: &str) -> io::Result<Option<Value>>;
    fn write(&mut self, name: &str, value: &Value) -> io::Result<()>;
    fn delete(&mut self, name: &str) -> io::Result<()>;
}

fn transition<S: Store>(store: &mut S, snapshot: &Snapshot, ram: &Value) -> io::Result<()> {
    for (name, original) in [("TEMP", &snapshot.temp), ("TMP", &snapshot.tmp)] {
        if store.read(name)?.as_ref() == Some(ram) {
            match original {
                Some(value) => store.write(name, value)?,
                None => store.delete(name)?,
            }
        }
    }
    Ok(())
}

fn reject_stale_ram(snapshot: &Snapshot, ram: &Value) -> io::Result<()> {
    if [&snapshot.temp, &snapshot.tmp]
        .into_iter()
        .flatten()
        .any(|value| value.bytes == ram.bytes)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TEMP/TMP points to R:\\Temp without a saved original; refusing to guess",
        ));
    }
    Ok(())
}

#[cfg(windows)]
mod registry {
    use super::*;
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

    type Hkey = *mut std::ffi::c_void;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            key: Hkey,
            sub: *const u16,
            options: u32,
            access: u32,
            out: *mut Hkey,
        ) -> i32;
        fn RegCreateKeyExW(
            key: Hkey,
            sub: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            access: u32,
            sec: *mut std::ffi::c_void,
            out: *mut Hkey,
            disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            key: Hkey,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            size: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            key: Hkey,
            name: *const u16,
            reserved: u32,
            kind: u32,
            data: *const u8,
            size: u32,
        ) -> i32;
        fn RegDeleteValueW(key: Hkey, name: *const u16) -> i32;
        fn RegFlushKey(key: Hkey) -> i32;
        fn RegCloseKey(key: Hkey) -> i32;
    }

    const CURRENT_USER: Hkey = 0x80000001_u32 as i32 as isize as Hkey;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const KEY_CREATE_SUB_KEY: u32 = 0x0004;
    const KEY_READ: u32 = 0x20019;
    const REG_BINARY: u32 = 3;

    struct Key(Hkey);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        OsStr::new(value).encode_wide().chain(Some(0)).collect()
    }

    fn error(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    fn open_environment(access: u32) -> io::Result<Option<Key>> {
        unsafe {
            let mut handle = ptr::null_mut();
            let result = RegOpenKeyExW(
                CURRENT_USER,
                wide("Environment").as_ptr(),
                0,
                access,
                &mut handle,
            );
            match result {
                0 => Ok(Some(Key(handle))),
                2 => Ok(None),
                code => Err(error(code)),
            }
        }
    }

    fn open_journal(create: bool, access: u32) -> io::Result<Option<Key>> {
        unsafe {
            let mut parent = ptr::null_mut();
            let parent_result = RegOpenKeyExW(
                CURRENT_USER,
                wide("Software").as_ptr(),
                0,
                if create { KEY_CREATE_SUB_KEY } else { KEY_READ },
                &mut parent,
            );
            if parent_result == 2 && !create {
                return Ok(None);
            }
            if parent_result != 0 {
                return Err(error(parent_result));
            }
            let parent = Key(parent);
            let mut handle = ptr::null_mut();
            let path = wide("RAMDisk");
            let result = if create {
                RegCreateKeyExW(
                    parent.0,
                    path.as_ptr(),
                    0,
                    ptr::null_mut(),
                    0,
                    access,
                    ptr::null_mut(),
                    &mut handle,
                    ptr::null_mut(),
                )
            } else {
                RegOpenKeyExW(parent.0, path.as_ptr(), 0, access, &mut handle)
            };
            match result {
                0 => Ok(Some(Key(handle))),
                2 => Ok(None),
                code => Err(error(code)),
            }
        }
    }

    unsafe fn query(key: Hkey, name: &str) -> io::Result<Option<Value>> {
        let mut kind = 0;
        let mut size = 0;
        let name = wide(name);
        let result = RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            ptr::null_mut(),
            &mut size,
        );
        if result == 2 {
            return Ok(None);
        }
        if result != 0 {
            return Err(error(result));
        }
        let mut bytes = vec![0; size as usize];
        let result = RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null_mut(),
            &mut kind,
            bytes.as_mut_ptr(),
            &mut size,
        );
        if result != 0 {
            return Err(error(result));
        }
        bytes.truncate(size as usize);
        Ok(Some(Value { kind, bytes }))
    }

    pub fn journal() -> io::Result<Option<Snapshot>> {
        let Some(key) = open_journal(false, KEY_QUERY_VALUE)? else {
            return Ok(None);
        };
        let Some(value) = (unsafe { query(key.0, "OriginalEnvironment")? }) else {
            return Ok(None);
        };
        if value.kind != REG_BINARY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "TEMP snapshot registry value is not REG_BINARY",
            ));
        }
        decode(&value.bytes).map(Some)
    }

    pub fn save(snapshot: &Snapshot) -> io::Result<()> {
        let key = open_journal(true, KEY_SET_VALUE | KEY_QUERY_VALUE)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let bytes = encode(snapshot);
        let result = unsafe {
            RegSetValueExW(
                key.0,
                wide("OriginalEnvironment").as_ptr(),
                0,
                REG_BINARY,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if result != 0 {
            return Err(error(result));
        }
        let result = unsafe { RegFlushKey(key.0) };
        if result != 0 {
            return Err(error(result));
        }
        Ok(())
    }

    fn clear_journal() -> io::Result<()> {
        let Some(key) = open_journal(false, KEY_SET_VALUE)? else {
            return Ok(());
        };
        let result = unsafe { RegDeleteValueW(key.0, wide("OriginalEnvironment").as_ptr()) };
        if result == 0 || result == 2 {
            Ok(())
        } else {
            Err(error(result))
        }
    }

    impl Store for Environment {
        fn read(&mut self, name: &str) -> io::Result<Option<Value>> {
            let Some(key) = open_environment(KEY_QUERY_VALUE)? else {
                return Ok(None);
            };
            unsafe { query(key.0, name) }
        }

        fn write(&mut self, name: &str, value: &Value) -> io::Result<()> {
            let key = open_environment(KEY_SET_VALUE)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            let result = unsafe {
                RegSetValueExW(
                    key.0,
                    wide(name).as_ptr(),
                    0,
                    value.kind,
                    value.bytes.as_ptr(),
                    value.bytes.len() as u32,
                )
            };
            if result == 0 {
                Ok(())
            } else {
                Err(error(result))
            }
        }

        fn delete(&mut self, name: &str) -> io::Result<()> {
            let Some(key) = open_environment(KEY_SET_VALUE)? else {
                return Ok(());
            };
            let result = unsafe { RegDeleteValueW(key.0, wide(name).as_ptr()) };
            if result == 0 || result == 2 {
                Ok(())
            } else {
                Err(error(result))
            }
        }
    }

    pub struct Environment;

    pub fn capture() -> io::Result<()> {
        if journal()?.is_some() {
            return Ok(());
        }
        let mut store = Environment;
        let snapshot = Snapshot {
            temp: store.read("TEMP")?,
            tmp: store.read("TMP")?,
        };
        reject_stale_ram(&snapshot, &ram_value())?;
        save(&snapshot)
    }

    pub fn restore() -> io::Result<bool> {
        let Some(snapshot) = journal()? else {
            return Ok(false);
        };
        let mut environment = Environment;
        transition(&mut environment, &snapshot, &ram_value())?;
        clear_journal()?;
        Ok(true)
    }

    pub fn set_ram() -> io::Result<()> {
        capture()?;
        let mut environment = Environment;
        let value = ram_value();
        environment.write("TEMP", &value)?;
        environment.write("TMP", &value)
    }
}

#[cfg(windows)]
fn ram_value() -> Value {
    use std::os::windows::ffi::OsStrExt;
    let mut bytes = std::ffi::OsStr::new(crate::windows::TEMP)
        .encode_wide()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    bytes.extend([0, 0]);
    Value { kind: 1, bytes }
}

#[cfg(windows)]
pub fn restore() -> io::Result<bool> {
    // Stop the watchdog before manual restore; concurrent journal writers are unsupported.
    registry::restore()
}

#[cfg(windows)]
pub fn set_ram() -> io::Result<()> {
    registry::set_ram()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        temp: Option<Value>,
        tmp: Option<Value>,
        fail_tmp_write: bool,
    }

    impl Store for Fake {
        fn read(&mut self, name: &str) -> io::Result<Option<Value>> {
            Ok(if name == "TEMP" {
                self.temp.clone()
            } else {
                self.tmp.clone()
            })
        }

        fn write(&mut self, name: &str, value: &Value) -> io::Result<()> {
            if name == "TMP" && self.fail_tmp_write {
                return Err(io::Error::other("injected write failure"));
            }
            if name == "TEMP" {
                self.temp = Some(value.clone());
            } else {
                self.tmp = Some(value.clone());
            }
            Ok(())
        }

        fn delete(&mut self, name: &str) -> io::Result<()> {
            if name == "TEMP" {
                self.temp = None;
            } else {
                self.tmp = None;
            }
            Ok(())
        }
    }

    fn value(path: &[u8], kind: u32) -> Value {
        Value {
            kind,
            bytes: path.to_vec(),
        }
    }

    #[test]
    fn snapshot_roundtrip_keeps_types_bytes_and_missing() {
        let snapshot = Snapshot {
            temp: Some(value(&[0, 255, 1], 2)),
            tmp: None,
        };
        assert_eq!(decode(&encode(&snapshot)).unwrap(), snapshot);
    }

    #[test]
    fn restore_keeps_later_user_edit_and_restores_original() {
        let original = Snapshot {
            temp: Some(value(b"C:\\Temp", 2)),
            tmp: Some(value(b"D:\\Scratch", 1)),
        };
        let ram = value(b"R:\\Temp", 1);
        let mut fake = Fake {
            temp: Some(ram.clone()),
            tmp: Some(value(b"E:\\UserEdit", 1)),
            ..Fake::default()
        };
        transition(&mut fake, &original, &ram).unwrap();
        assert_eq!(fake.temp, original.temp);
        assert_eq!(fake.tmp, Some(value(b"E:\\UserEdit", 1)));
    }

    #[test]
    fn partial_restore_is_retryable_and_failed_write_propagates() {
        let original = Snapshot {
            temp: Some(value(b"C:\\Temp", 1)),
            tmp: Some(value(b"D:\\Scratch", 1)),
        };
        let ram = value(b"R:\\Temp", 1);
        let mut fake = Fake {
            temp: Some(ram.clone()),
            tmp: Some(ram.clone()),
            fail_tmp_write: true,
        };
        assert!(transition(&mut fake, &original, &ram).is_err());
        assert_eq!(fake.temp, original.temp);
        assert_eq!(fake.tmp, Some(ram.clone()));
        fake.fail_tmp_write = false;
        transition(&mut fake, &original, &ram).unwrap();
        assert_eq!(fake.tmp, original.tmp);
    }

    #[test]
    fn rejects_truncated_and_trailing_data() {
        assert!(decode(b"RTMP1\x01").is_err());
        let mut bytes = encode(&Snapshot {
            temp: None,
            tmp: None,
        });
        bytes.push(0);
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn refuses_to_snapshot_prerelease_ram_path() {
        let snapshot = Snapshot {
            temp: Some(value(b"R:\\Temp", 1)),
            tmp: None,
        };
        assert!(reject_stale_ram(&snapshot, &value(b"R:\\Temp", 1)).is_err());
        assert!(reject_stale_ram(&snapshot, &value(b"C:\\Temp", 1)).is_ok());
    }
}
