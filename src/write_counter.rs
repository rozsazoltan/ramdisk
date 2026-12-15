use std::io;

const STATISTICS_RECORD_SIZE: usize = 128;
const STATISTICS_BUFFER_SIZE: usize = 64 * 1024;
const FILESYSTEM_TYPE_FAT: u16 = 2;
const PAGING_WRITE_BYTES_OFFSET: usize = 24;
const NONCACHED_WRITE_BYTES_OFFSET: usize = 80;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct WriteCounts {
    paging: u32,
    noncached: u32,
}

#[derive(Default)]
pub struct Counter {
    previous: Option<Vec<WriteCounts>>,
    total: u64,
}

impl Counter {
    pub fn sample(&mut self, root: &str) -> io::Result<u64> {
        self.update(read_statistics(root)?)
    }

    fn update(&mut self, current: Vec<WriteCounts>) -> io::Result<u64> {
        if current.is_empty() {
            return Err(invalid_data("filesystem statistics contain no records"));
        }

        let delta = match &self.previous {
            None => sum_counts(
                current
                    .iter()
                    .flat_map(|counts| [counts.paging, counts.noncached]),
            )?,
            Some(previous) if previous.len() == current.len() => sum_counts(
                current
                    .iter()
                    .zip(previous)
                    .flat_map(|(current, previous)| {
                        [
                            current.paging.wrapping_sub(previous.paging),
                            current.noncached.wrapping_sub(previous.noncached),
                        ]
                    }),
            )?,
            Some(_) => return Err(invalid_data("filesystem statistics record count changed")),
        };
        let total = self
            .total
            .checked_add(delta)
            .ok_or_else(|| invalid_data("cumulative write count overflowed"))?;

        self.previous = Some(current);
        self.total = total;
        Ok(total)
    }
}

fn sum_counts(mut counts: impl Iterator<Item = u32>) -> io::Result<u64> {
    counts.try_fold(0_u64, |sum, count| {
        sum.checked_add(u64::from(count))
            .ok_or_else(|| invalid_data("filesystem write count overflowed"))
    })
}

fn parse_statistics(buffer: &[u8]) -> io::Result<Vec<WriteCounts>> {
    if buffer.is_empty() || buffer.len() % STATISTICS_RECORD_SIZE != 0 {
        return Err(invalid_data("filesystem statistics are truncated"));
    }

    buffer
        .chunks_exact(STATISTICS_RECORD_SIZE)
        .map(|record| {
            let filesystem_type = u16::from_le_bytes([record[0], record[1]]);
            let structure_size =
                u32::from_le_bytes([record[4], record[5], record[6], record[7]]) as usize;
            if filesystem_type != FILESYSTEM_TYPE_FAT || structure_size != STATISTICS_RECORD_SIZE {
                return Err(invalid_data(
                    "filesystem statistics have an unsupported layout",
                ));
            }

            Ok(WriteCounts {
                paging: read_u32(record, PAGING_WRITE_BYTES_OFFSET),
                noncached: read_u32(record, NONCACHED_WRITE_BYTES_OFFSET),
            })
        })
        .collect()
}

fn read_u32(record: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        record[offset],
        record[offset + 1],
        record[offset + 2],
        record[offset + 3],
    ])
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(windows)]
fn read_statistics(root: &str) -> io::Result<Vec<WriteCounts>> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
    const FILE_SHARE_ALL: u32 = 0x0000_0007;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FSCTL_FILESYSTEM_GET_STATISTICS: u32 = 0x0009_0060;

    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            device: *mut std::ffi::c_void,
            control_code: u32,
            input: *const std::ffi::c_void,
            input_size: u32,
            output: *mut std::ffi::c_void,
            output_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> i32;
    }

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)?;
    let mut buffer = vec![0_u8; STATISTICS_BUFFER_SIZE];
    let mut bytes_returned = 0_u32;

    let succeeded = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as *mut std::ffi::c_void,
            FSCTL_FILESYSTEM_GET_STATISTICS,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            STATISTICS_BUFFER_SIZE as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }

    let bytes_returned = usize::try_from(bytes_returned)
        .map_err(|_| invalid_data("filesystem statistics length is invalid"))?;
    let statistics = buffer
        .get(..bytes_returned)
        .ok_or_else(|| invalid_data("filesystem statistics length exceeds buffer"))?;
    parse_statistics(statistics)
}

#[cfg(not(windows))]
fn read_statistics(_root: &str) -> io::Result<Vec<WriteCounts>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "filesystem write statistics are only available on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(paging: u32, noncached: u32) -> [u8; STATISTICS_RECORD_SIZE] {
        let mut record = [0_u8; STATISTICS_RECORD_SIZE];
        record[0..2].copy_from_slice(&FILESYSTEM_TYPE_FAT.to_le_bytes());
        record[4..8].copy_from_slice(&(STATISTICS_RECORD_SIZE as u32).to_le_bytes());
        record[PAGING_WRITE_BYTES_OFFSET..PAGING_WRITE_BYTES_OFFSET + 4]
            .copy_from_slice(&paging.to_le_bytes());
        record[NONCACHED_WRITE_BYTES_OFFSET..NONCACHED_WRITE_BYTES_OFFSET + 4]
            .copy_from_slice(&noncached.to_le_bytes());
        record
    }

    #[test]
    fn first_sample_sums_raw_values_and_later_samples_add_deltas() {
        let mut counter = Counter::default();
        let first = parse_statistics(&record(10, 20)).unwrap();
        let second = parse_statistics(&record(15, 28)).unwrap();

        assert_eq!(counter.update(first).unwrap(), 30);
        assert_eq!(counter.update(second).unwrap(), 43);
    }

    #[test]
    fn each_counter_wraps_independently() {
        let mut counter = Counter::default();
        let first = parse_statistics(&record(u32::MAX - 1, 7)).unwrap();
        let second = parse_statistics(&record(2, 10)).unwrap();
        let third = parse_statistics(&record(3, 1)).unwrap();

        assert_eq!(counter.update(first).unwrap(), u64::from(u32::MAX - 1) + 7);
        assert_eq!(counter.update(second).unwrap(), u64::from(u32::MAX) + 13);
        assert_eq!(counter.update(third).unwrap(), u64::from(u32::MAX) * 2 + 6);
    }

    #[test]
    fn rejects_truncated_or_unsupported_statistics() {
        assert!(parse_statistics(&record(1, 2)[..STATISTICS_RECORD_SIZE - 1]).is_err());

        let mut unsupported = record(1, 2);
        unsupported[0..2].copy_from_slice(&1_u16.to_le_bytes());
        assert!(parse_statistics(&unsupported).is_err());
    }
}
