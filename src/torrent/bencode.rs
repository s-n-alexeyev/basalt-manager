//! Bencode encoding/decoding (the BitTorrent serialization format). Mirrors
//! `_bencode`, `_bdecode_at` and `_bdecode`. Dict keys are kept sorted
//! (BTreeMap), as bencode requires.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bencode {
    Int(i64),
    /// UTF-8 text (encoded as a length-prefixed byte string).
    Str(String),
    /// Raw bytes (length-prefixed).
    Bytes(Vec<u8>),
    List(Vec<Bencode>),
    Dict(BTreeMap<String, Bencode>),
}

impl Bencode {
    pub fn int(i: i64) -> Self {
        Bencode::Int(i)
    }
    pub fn str(s: &str) -> Self {
        Bencode::Str(s.to_string())
    }
    pub fn bytes(b: impl Into<Vec<u8>>) -> Self {
        Bencode::Bytes(b.into())
    }
    pub fn list(items: Vec<Bencode>) -> Self {
        Bencode::List(items)
    }
    pub fn dict(map: BTreeMap<String, Bencode>) -> Self {
        Bencode::Dict(map)
    }

    /// Try to read this value as a byte string (raw bytes).
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Bencode::Bytes(b) => Some(b),
            Bencode::Str(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<String> {
        match self {
            Bencode::Str(s) => Some(s.clone()),
            Bencode::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Bencode::Int(i) => Some(*i),
            _ => None,
        }
    }
    pub fn as_dict(&self) -> Option<&BTreeMap<String, Bencode>> {
        match self {
            Bencode::Dict(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&Vec<Bencode>> {
        match self {
            Bencode::List(l) => Some(l),
            _ => None,
        }
    }
}

/// Encode a Bencode value to bytes.
pub fn encode(v: &Bencode) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(v, &mut out);
    out
}

fn encode_into(v: &Bencode, out: &mut Vec<u8>) {
    match v {
        Bencode::Int(i) => {
            out.push(b'i');
            out.extend_from_slice(i.to_string().as_bytes());
            out.push(b'e');
        }
        Bencode::Str(s) => encode_bytes(s.as_bytes(), out),
        Bencode::Bytes(b) => encode_bytes(b, out),
        Bencode::List(items) => {
            out.push(b'l');
            for it in items {
                encode_into(it, out);
            }
            out.push(b'e');
        }
        Bencode::Dict(map) => {
            out.push(b'd');
            // BTreeMap iterates in sorted key order (bencode requirement).
            for (k, val) in map {
                encode_bytes(k.as_bytes(), out);
                encode_into(val, out);
            }
            out.push(b'e');
        }
    }
}

fn encode_bytes(raw: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(raw.len().to_string().as_bytes());
    out.push(b':');
    out.extend_from_slice(raw);
}

/// Decode one bencoded value at `pos`; returns (value, position after it).
pub fn decode_at(data: &[u8], pos: usize) -> Result<(Bencode, usize), String> {
    if pos >= data.len() {
        return Err("unexpected end of input".to_string());
    }
    match data[pos] {
        b'i' => {
            let rel = data[pos..]
                .iter()
                .position(|&b| b == b'e')
                .ok_or_else(|| "unterminated integer".to_string())?;
            let end = pos + rel;
            let s = std::str::from_utf8(&data[pos + 1..end]).map_err(|e| e.to_string())?;
            let i = s.parse::<i64>().map_err(|e| e.to_string())?;
            Ok((Bencode::Int(i), end + 1))
        }
        b'l' => {
            let mut p = pos + 1;
            let mut out = Vec::new();
            loop {
                if p >= data.len() {
                    return Err("unterminated list".to_string());
                }
                if data[p] == b'e' {
                    p += 1;
                    break;
                }
                let (v, np) = decode_at(data, p)?;
                out.push(v);
                p = np;
            }
            Ok((Bencode::List(out), p))
        }
        b'd' => {
            let mut p = pos + 1;
            let mut map = BTreeMap::new();
            loop {
                if p >= data.len() {
                    return Err("unterminated dict".to_string());
                }
                if data[p] == b'e' {
                    p += 1;
                    break;
                }
                let (k, np) = decode_at(data, p)?;
                let key = match k {
                    Bencode::Bytes(b) => String::from_utf8_lossy(&b).into_owned(),
                    Bencode::Str(s) => s,
                    _ => return Err("dict key is not a string".to_string()),
                };
                let (v, np2) = decode_at(data, np)?;
                map.insert(key, v);
                p = np2;
            }
            Ok((Bencode::Dict(map), p))
        }
        _ => {
            // Byte string: <len>:<raw>
            let rel = data[pos..]
                .iter()
                .position(|&b| b == b':')
                .ok_or_else(|| "string length has no colon".to_string())?;
            let colon = pos + rel;
            let len_str = std::str::from_utf8(&data[pos..colon]).map_err(|e| e.to_string())?;
            let len = len_str.parse::<usize>().map_err(|e| e.to_string())?;
            let start = colon + 1;
            let end = start.checked_add(len).ok_or_else(|| "string length overflow".to_string())?;
            if end > data.len() {
                return Err("string extends beyond input".to_string());
            }
            Ok((Bencode::Bytes(data[start..end].to_vec()), end))
        }
    }
}

/// Decode a fully bencoded value (the whole input must be consumed).
pub fn decode(data: &[u8]) -> Result<Bencode, String> {
    let (v, pos) = decode_at(data, 0)?;
    if pos != data.len() {
        return Err("trailing data after bencoded value".to_string());
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_int_list_bytes() {
        // Int and Bytes survive a round-trip exactly (decode yields Bytes for
        // all length-prefixed strings, so Str is compared via as_str, not eq).
        let v = Bencode::list(vec![Bencode::int(42), Bencode::bytes(b"egg".to_vec())]);
        let enc = encode(&v);
        let dec = decode(&enc).unwrap();
        assert_eq!(dec, v);
    }

    #[test]
    fn str_encodes_like_bytes() {
        let s = Bencode::str("spam");
        let b = Bencode::bytes(b"spam".to_vec());
        assert_eq!(encode(&s), encode(&b));
        // Decoding a Str-encoded value yields Bytes with the same content.
        let dec = decode(&encode(&s)).unwrap();
        assert_eq!(dec.as_str().unwrap(), "spam");
    }

    #[test]
    fn dict_keys_sorted() {
        let mut m = BTreeMap::new();
        m.insert("zebra".to_string(), Bencode::int(1));
        m.insert("apple".to_string(), Bencode::int(2));
        let enc = encode(&Bencode::Dict(m));
        // "apple" must come before "zebra".
        let s = String::from_utf8_lossy(&enc);
        let apple = s.find("apple").unwrap();
        let zebra = s.find("zebra").unwrap();
        assert!(apple < zebra);
    }

    #[test]
    fn decode_known_vector() {
        // d3:spii42e4:spam4:spame -> {"spi": 42, "spam": "spam"}
        let data = b"d3:spii42e4:spam4:spame";
        let v = decode(data).unwrap();
        let m = v.as_dict().unwrap();
        assert_eq!(m.get("spi").unwrap().as_int(), Some(42));
        assert_eq!(m.get("spam").unwrap().as_str().unwrap(), "spam");
    }

    #[test]
    fn trailing_data_rejected() {
        assert!(decode(b"i1eXX").is_err());
    }
}
