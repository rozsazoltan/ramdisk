pub fn decode_fixed_version(bytes: &[u8]) -> Result<(u16, u16, u16, u16), &'static str> {
    if bytes.len() < 52 {
        return Err("fixed version structure is truncated");
    }
    let word = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    if word(0) != 0xFEEF04BD {
        return Err("invalid VS_FIXEDFILEINFO signature");
    }
    let ms = word(8);
    let ls = word(12);
    Ok(((ms >> 16) as u16, ms as u16, (ls >> 16) as u16, ls as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_version_fields_use_file_version_words() {
        let mut fixture = [0u8; 52];
        fixture[0..4].copy_from_slice(&0xFEEF04BD_u32.to_le_bytes());
        fixture[8..12].copy_from_slice(&((2u32 << 16) | 2).to_le_bytes());
        fixture[12..16].copy_from_slice(&((26323u32 << 16) | 0).to_le_bytes());
        assert_eq!(decode_fixed_version(&fixture).unwrap(), (2, 2, 26323, 0));
    }

    #[test]
    fn rejects_truncated_or_invalid_structures() {
        assert!(decode_fixed_version(&[0u8; 51]).is_err());
        let mut fixture = [0u8; 52];
        fixture[0..4].copy_from_slice(&0xFEEF04BD_u32.to_le_bytes());
        fixture[0] = 0;
        assert!(decode_fixed_version(&fixture).is_err());
    }
}
