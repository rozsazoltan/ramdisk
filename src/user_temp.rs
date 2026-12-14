#[cfg(windows)]
mod registry {
    use ramdisk::journal::{decode, encode, ram_value, reject_stale_ram, transition, Snapshot, Store, Value};
    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr};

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

    pub fn capture(ram_temp: &str) -> io::Result<()> {
        if journal()?.is_some() {
            return Ok(());
        }
        let mut store = Environment;
        let snapshot = Snapshot {
            temp: store.read("TEMP")?,
            tmp: store.read("TMP")?,
        };
        reject_stale_ram(&snapshot, &ram_value(ram_temp))?;
        save(&snapshot)
    }

    pub fn restore(ram_temp: &str) -> io::Result<bool> {
        let Some(snapshot) = journal()? else {
            return Ok(false);
        };
        let mut environment = Environment;
        transition(&mut environment, &snapshot, &ram_value(ram_temp))?;
        clear_journal()?;
        Ok(true)
    }

    pub fn set_ram(ram_temp: &str) -> io::Result<()> {
        capture(ram_temp)?;
        let mut environment = Environment;
        let value = ram_value(ram_temp);
        environment.write("TEMP", &value)?;
        environment.write("TMP", &value)
    }
}

#[cfg(windows)]
pub fn restore(ram_temp: &str) -> std::io::Result<bool> {
    // Stop the watchdog before manual restore; concurrent journal writers are unsupported.
    registry::restore(ram_temp)
}

#[cfg(windows)]
pub fn set_ram(ram_temp: &str) -> std::io::Result<()> {
    registry::set_ram(ram_temp)
}
