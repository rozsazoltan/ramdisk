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

pub fn ram_value(path: &str) -> Value {
    let mut bytes: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.extend([0, 0]);
    Value { kind: 1, bytes }
}

pub fn encode(snapshot: &Snapshot) -> Vec<u8> {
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

pub fn decode(bytes: &[u8]) -> io::Result<Snapshot> {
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

pub trait Store {
    fn read(&mut self, name: &str) -> io::Result<Option<Value>>;
    fn write(&mut self, name: &str, value: &Value) -> io::Result<()>;
    fn delete(&mut self, name: &str) -> io::Result<()>;
}

pub fn transition<S: Store>(store: &mut S, snapshot: &Snapshot, ram: &Value) -> io::Result<()> {
    for (name, original) in [("TEMP", &snapshot.temp), ("TMP", &snapshot.tmp)] {
        // Compare bytes, not the registry kind: a type rewrite still points at RAM.
        if store
            .read(name)?
            .is_some_and(|value| value.bytes == ram.bytes)
        {
            match original {
                Some(value) => store.write(name, value)?,
                None => store.delete(name)?,
            }
        }
    }
    Ok(())
}

pub fn reject_stale_ram(snapshot: &Snapshot, ram: &Value) -> io::Result<()> {
    if [&snapshot.temp, &snapshot.tmp]
        .into_iter()
        .flatten()
        .any(|value| value.bytes == ram.bytes)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TEMP/TMP points to the RAM disk without a saved original; refusing to guess",
        ));
    }
    Ok(())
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
    fn restore_accepts_the_ram_path_with_another_kind() {
        let original = Snapshot {
            temp: Some(value(b"C:\\Temp", 2)),
            tmp: None,
        };
        let ram = ram_value(r"R:\Temp");
        let mut fake = Fake {
            temp: Some(Value {
                kind: 2,
                bytes: ram.bytes.clone(),
            }),
            ..Fake::default()
        };
        transition(&mut fake, &original, &ram).unwrap();
        assert_eq!(fake.temp, original.temp);
    }

    #[test]
    fn partial_restore_is_retryable_and_failed_write_propagates() {
        let original = Snapshot {
            temp: Some(value(b"C:\\Temp", 2)),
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
    fn ram_value_matches_the_registry_string() {
        let mut bytes: Vec<u8> = r"Q:\Scratch"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        bytes.extend([0, 0]);
        assert_eq!(
            ram_value(r"Q:\Scratch"),
            Value { kind: 1, bytes }
        );
    }

    #[test]
    fn refuses_to_snapshot_prerelease_ram_path() {
        let ram = value(b"R:\\Temp", 1);
        let snapshot = Snapshot {
            temp: None,
            tmp: Some(ram.clone()),
        };
        assert!(reject_stale_ram(&snapshot, &ram).is_err());
        let snapshot = Snapshot {
            temp: Some(value(b"C:\\Temp", 1)),
            tmp: None,
        };
        assert!(reject_stale_ram(&snapshot, &ram).is_ok());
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
}
