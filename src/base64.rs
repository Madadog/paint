//! Bytes as letters, for pictures inside text files.

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let v = (c[0] as u32) << 16 | (c.get(1).copied().unwrap_or(0) as u32) << 8 | c.get(2).copied().unwrap_or(0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { LETTERS[(v >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// What each letter stands for; 64 for those that stand for nothing.
const VALUES: [u8; 256] = {
    let mut out = [64; 256];
    let mut i = 0;
    while i < 64 {
        out[LETTERS[i] as usize] = i as u8;
        i += 1;
    }
    out
};

/// `None` if there is anything in it that does not belong.
pub fn decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = VALUES[c as usize];
        if v == 64 {
            return None;
        }
        bits = bits << 6 | v as u32;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_go_there_and_back() {
        assert_eq!(encode(b"Specks"), "U3BlY2tz");
        for data in [&b""[..], b"a", b"ab", b"abc", &[0, 255, 128, 7, 9]] {
            assert_eq!(decode(&encode(data)).unwrap(), data);
        }
        assert_eq!(decode("a*b"), None);
    }
}
