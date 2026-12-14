use std::collections::HashMap;
use std::str;

use crate::data::is_valid_uuid;

/// Giá trị đọc từ wire format Protobuf thô (không cần file `.proto` hay `protoc`).
///
/// Lifetime `'a` cho thấy biến thể `Bytes` mượn trực tiếp slice `&[u8]` từ buffer gốc,
/// giúp zero-copy (không cấp phát thêm bộ nhớ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireValue<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

impl<'a> WireValue<'a> {
    pub fn as_bytes(self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            Self::Varint(_) => None,
        }
    }

    pub fn as_varint(self) -> Option<u64> {
        match self {
            Self::Varint(v) => Some(v),
            Self::Bytes(_) => None,
        }
    }
}

fn read_varint(buf: &[u8], offset: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    for shift in (0..70).step_by(7) {
        let byte = *buf.get(*offset)?;
        *offset += 1;
        value |= u64::from(byte & 0x7f) << (shift.min(63));
        if (byte & 0x80) == 0 {
            return Some(value);
        }
    }
    None
}

/// Duyệt toàn bộ `(field_number, WireValue)` trong buffer Protobuf.
/// Dừng an toàn khi gặp EOF, varint lỗi hoặc phần đuôi bị cắt cụt (never panics).
pub fn iter_fields(buf: &[u8]) -> Vec<(u32, WireValue<'_>)> {
    let mut out = Vec::new();
    let mut offset = 0usize;

    while offset < buf.len() {
        let Some(tag) = read_varint(buf, &mut offset) else {
            break;
        };
        let field = (tag >> 3) as u32;
        let wire = (tag & 7) as u8;
        if field == 0 {
            break;
        }
        match wire {
            0 => {
                let Some(val) = read_varint(buf, &mut offset) else {
                    break;
                };
                out.push((field, WireValue::Varint(val)));
            }
            1 => {
                if buf.len().saturating_sub(offset) < 8 {
                    break;
                }
                offset += 8;
            }
            5 => {
                if buf.len().saturating_sub(offset) < 4 {
                    break;
                }
                offset += 4;
            }
            2 => {
                let Some(len_u64) = read_varint(buf, &mut offset) else {
                    break;
                };
                let Ok(len) = usize::try_from(len_u64) else {
                    break;
                };
                if len > buf.len().saturating_sub(offset) {
                    break;
                }
                let slice = &buf[offset..offset + len];
                offset += len;
                out.push((field, WireValue::Bytes(slice)));
            }
            _ => break,
        }
    }

    out
}

/// Gom các field đầu tiên theo từng `field_number`, tương đồng với `protoFields` trong `context-engine.mjs`.
pub fn proto_fields(buf: &[u8]) -> HashMap<u32, WireValue<'_>> {
    let mut map = HashMap::new();
    for (field, val) in iter_fields(buf) {
        map.entry(field).or_insert(val);
    }
    map
}

/// Lấy slice `Bytes` đầu tiên có `field_number == target`.
pub fn field_bytes(buf: &[u8], target: u32) -> Option<&[u8]> {
    iter_fields(buf)
        .into_iter()
        .find_map(|(field, val)| (field == target).then(|| val.as_bytes()).flatten())
}

/// Lấy tất cả slice `Bytes` lặp lại có `field_number == target`.
#[allow(dead_code)]
pub fn all_field_bytes(buf: &[u8], target: u32) -> Vec<&[u8]> {
    iter_fields(buf)
        .into_iter()
        .filter_map(|(field, val)| (field == target).then(|| val.as_bytes()).flatten())
        .collect()
}

/// Lấy giá trị `Varint` đầu tiên có `field_number == target`.
pub fn field_varint(buf: &[u8], target: u32) -> Option<u64> {
    iter_fields(buf)
        .into_iter()
        .find_map(|(field, val)| (field == target).then(|| val.as_varint()).flatten())
}

/// Trích xuất `cascade_id` gốc từ bản ghi metadata của một cuộc trò chuyện CLI được fork từ Desktop
/// theo đường dẫn field `20 -> 4`.
pub fn extract_source_desktop_id(metadata: &[u8]) -> Option<String> {
    let cascade_meta = field_bytes(metadata, 20)?;
    let raw = field_bytes(cascade_meta, 4)?;
    let decoded = str::from_utf8(raw).ok()?.trim();
    is_valid_uuid(decoded).then(|| decoded.to_string())
}

#[cfg(test)]
pub(crate) mod test_helpers {
    pub fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    pub fn encode_varint_field(field: u32, v: u64, out: &mut Vec<u8>) {
        encode_varint(u64::from(field) << 3, out);
        encode_varint(v, out);
    }

    pub fn encode_bytes_field(field: u32, data: &[u8], out: &mut Vec<u8>) {
        encode_varint((u64::from(field) << 3) | 2, out);
        encode_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;

    #[test]
    fn parses_varint_nested_bytes_and_handles_truncated_tail() {
        let mut inner = Vec::new();
        encode_varint_field(2, 123_456, &mut inner);
        encode_bytes_field(4, b"5273e3c7-2c91-4983-bdc8-0c085ec346c9", &mut inner);

        let mut outer = Vec::new();
        encode_varint_field(1, 7, &mut outer);
        encode_bytes_field(20, &inner, &mut outer);
        // Thêm phần đuôi bị cắt cụt để test an toàn
        outer.extend_from_slice(&[0x12, 0x7f]);

        assert_eq!(field_varint(&outer, 1), Some(7));
        assert_eq!(
            extract_source_desktop_id(&outer).as_deref(),
            Some("5273e3c7-2c91-4983-bdc8-0c085ec346c9")
        );

        let sub = field_bytes(&outer, 20).expect("field 20 missing");
        assert_eq!(field_varint(sub, 2), Some(123_456));
    }

    #[test]
    fn rejects_invalid_desktop_id() {
        let mut inner = Vec::new();
        encode_bytes_field(4, b"not-a-valid-uuid", &mut inner);
        let mut outer = Vec::new();
        encode_bytes_field(20, &inner, &mut outer);

        assert_eq!(extract_source_desktop_id(&outer), None);
    }
}
