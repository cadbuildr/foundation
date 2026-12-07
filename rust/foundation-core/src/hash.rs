//! Node ids: SHA-256 of the node's JSON (`hash.py` `compute_hash`), then the
//! minimal unique prefix of at least 4 hex digits (`_truncate_dag_hashes`).

use std::collections::{HashMap, HashSet};

use sha2::{Digest, Sha256};

use crate::rt::{Error, R};

/// Lower-case hex SHA-256 of `text`.
pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((b & 15) as u32, 16).unwrap());
    }
    out
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

/// Full hash → shortest id unique among `hashes` (at least `initial` digits).
pub fn truncated_ids(hashes: &[&str], initial: usize) -> R<HashMap<String, String>> {
    let mut sorted: Vec<&str> = hashes.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let mut out = HashMap::with_capacity(n);
    let mut seen: HashSet<String> = HashSet::with_capacity(n);
    for i in 0..n {
        let h = sorted[i];
        let mut len = initial;
        if i > 0 {
            len = len.max(common_prefix(h, sorted[i - 1]) + 1);
        }
        if i + 1 < n {
            len = len.max(common_prefix(h, sorted[i + 1]) + 1);
        }
        len = len.min(h.len());
        let mut id = h[..len].to_string();
        while seen.contains(&id) && id != h {
            len += 1;
            if len > h.len() {
                return Err(Error::value(format!("Cannot truncate hash {h} to a unique ID.")));
            }
            id = h[..len].to_string();
        }
        seen.insert(id.clone());
        out.insert(h.to_string(), id);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_python_json() {
        // hashlib.sha256(json.dumps({"deps": {}, "params": {"value": 0.0}, "type": 8}, sort_keys=True).encode()).hexdigest()
        let h = sha256_hex(r#"{"deps": {}, "params": {"value": 0.0}, "type": 8}"#);
        assert_eq!(h.len(), 64);
        assert_eq!(&h[..4], "1839");
    }

    #[test]
    fn minimal_unique_prefixes() {
        let hs = ["abcd1234", "abcd5678", "ffff0000", "0123aaaa"];
        let ids = truncated_ids(&hs, 4).unwrap();
        assert_eq!(ids["abcd1234"], "abcd1");
        assert_eq!(ids["abcd5678"], "abcd5");
        assert_eq!(ids["ffff0000"], "ffff");
        assert_eq!(ids["0123aaaa"], "0123");
    }
}
