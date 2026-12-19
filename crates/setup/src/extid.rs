//! Derive native-messaging allowlist IDs from the bundled extension manifests.
//!
//! Chrome/Edge extension ID = first 16 bytes of SHA-256 over the DER public key
//! in the manifest's `key` field, each nibble mapped to a..p.
//! Firefox uses the gecko add-on id from `browser_specific_settings.gecko.id`.

use std::path::Path;

/// Decode a standard base64 string (padding optional, whitespace ignored).
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    const VAL: [i8; 128] = {
        let mut t = [-1i8; 128];
        let mut i = 0usize;
        while i < 26 {
            t[(b'A' + i as u8) as usize] = i as i8;
            t[(b'a' + i as u8) as usize] = (i + 26) as i8;
            i += 1;
        }
        i = 0;
        while i < 10 {
            t[(b'0' + i as u8) as usize] = (i + 52) as i8;
            i += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t
    };
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes = match bytes.iter().position(|&b| b == b'=') {
        Some(p) => &bytes[..p],
        None => &bytes[..],
    };
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &ch in bytes {
        if ch >= 128 {
            return None;
        }
        let v = VAL[ch as usize];
        if v < 0 {
            return None;
        }
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Standard SHA-256 over a byte slice.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// Chrome/Edge extension ID from a manifest `key` (base64 DER public key).
pub fn chrome_id_from_key(key_b64: &str) -> Option<String> {
    let der = decode_base64(key_b64)?;
    if der.is_empty() {
        return None;
    }
    let hash = sha256(&der);
    let mut id = String::with_capacity(32);
    for &b in &hash[..16] {
        id.push((b'a' + (b >> 4)) as char);
        id.push((b'a' + (b & 0x0f)) as char);
    }
    Some(id)
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Extract allowlist IDs from a source tree's `extensions\{chrome,firefox}` manifests.
/// Returns chrome/edge extension IDs (deduped, chrome first) and firefox gecko IDs.
pub fn discover_extension_ids(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut chrome = Vec::new();
    let mut firefox = Vec::new();
    let chrome_manifest = root.join("extensions").join("chrome").join("manifest.json");
    if let Some(v) = read_json(&chrome_manifest) {
        if let Some(key) = v.get("key").and_then(|k| k.as_str()) {
            if let Some(id) = chrome_id_from_key(key) {
                chrome.push(id);
            }
        }
    }
    let ff_manifest = root.join("extensions").join("firefox").join("manifest.json");
    if let Some(v) = read_json(&ff_manifest) {
        if let Some(id) = v
            .pointer("/browser_specific_settings/gecko/id")
            .and_then(|k| k.as_str())
        {
            let id = id.trim();
            if !id.is_empty() {
                firefox.push(id.to_string());
            }
        }
    }
    (chrome, firefox)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip_known() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(decode_base64("").unwrap(), b"");
        assert!(decode_base64("!!!!").is_none());
    }

    #[test]
    fn sha256_known_vectors() {
        let empty = sha256(b"");
        let expect_empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(empty.iter().map(|b| format!("{b:02x}")).collect::<String>(), expect_empty);
        let abc = sha256(b"abc");
        let expect_abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(abc.iter().map(|b| format!("{b:02x}")).collect::<String>(), expect_abc);
    }

    #[test]
    fn derives_known_extension_id() {
        // Public key shipped in extension/manifest.json.
        let key = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA1AkmzbKNlK+PO97m6kdkZG1UEHc2f/aLkblkwSFJvQndBKZp3hfQIyYQ25PnfupntGia68TWtITQtAkfVr2q9VjbPRfQ7h2Gklw4JCPLYHPY+krS/MOAN4megQ5/Q5RbN0I6sC23IROuJqffd4TRRK1qGvVCyNbq5xay7zYeshew27qusAKnZuJ66tTxve/vdQXT6Ez8pKrHTOxfSElAPdsZMolFzKcLw5tVr8cH2p58lKYD0mZJMs2/49VxIpfqvvTAxgqroWiBSh3Vv/TEk3yr0P4TV+dNT0lk7FHsrquwMroCKJg8X5O/I5fKLlEbjPR8OmgvR1qEZHB2F444vQIDAQAB";
        assert_eq!(
            chrome_id_from_key(key).unwrap(),
            "oimblckkmhfeajegcdcncdbehapgkmbe"
        );
    }
}
