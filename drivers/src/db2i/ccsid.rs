//! Conversão de texto por CCSID (equivalente ao ConvTable do jt400).
//!
//! EBCDIC de um byte vem das tabelas geradas a partir do jt400 (`tables.rs`).
//! 1200/13488 = UTF-16BE, 1208 = UTF-8. 65535 é binário e não passa por aqui.

use super::tables::TABLES;

/// CCSID usado quando o servidor manda um que não conhecemos (DBCS/misto).
// TODO: CCSIDs DBCS e mistos (930, 937, 1399, 5035…) ainda não têm tabela.
pub const FALLBACK: u16 = 37;

pub fn is_unicode(ccsid: u16) -> bool {
    matches!(ccsid, 1200 | 13488 | 61952 | 1208)
}

fn table(ccsid: u16) -> &'static [u16; 256] {
    TABLES
        .iter()
        .find(|(c, _)| *c == ccsid)
        .or_else(|| TABLES.iter().find(|(c, _)| *c == FALLBACK))
        .map(|(_, t)| t)
        .expect("tabela do CCSID 37 sempre presente")
}

/// Bytes no CCSID dado -> texto. Nunca falha (caracteres inválidos viram U+FFFD).
pub fn decode(ccsid: u16, b: &[u8]) -> String {
    match ccsid {
        1200 | 13488 | 61952 => {
            let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
            String::from_utf16_lossy(&units)
        }
        1208 => String::from_utf8_lossy(b).into_owned(),
        _ => {
            let t = table(ccsid);
            b.iter().map(|&x| char::from_u32(t[x as usize] as u32).unwrap_or('\u{FFFD}')).collect()
        }
    }
}

/// Texto -> bytes no CCSID dado. Sem correspondência vira 0x3F (SUB), como no jt400.
pub fn encode(ccsid: u16, s: &str) -> Vec<u8> {
    match ccsid {
        1200 | 13488 | 61952 => s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        1208 => s.as_bytes().to_vec(),
        _ => {
            let t = table(ccsid);
            s.chars()
                .map(|ch| {
                    let u = ch as u32;
                    t.iter().position(|&x| x as u32 == u).map_or(0x3F, |p| p as u8)
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::vectors::{DECODE_UNI, ENCODE};
    use super::*;

    pub fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn tables_cover_required_ccsids() {
        for c in [37, 273, 277, 278, 280, 284, 285, 297, 500, 871, 1140, 1141, 1142, 1143, 1144, 1145, 1146, 1147, 1148, 1149] {
            assert!(TABLES.iter().any(|(x, _)| *x == c), "falta {c}");
        }
    }

    #[test]
    fn encode_decode_match_jt400() {
        for (ccsid, text, hex) in ENCODE {
            assert_eq!(encode(*ccsid, text), unhex(hex), "encode {ccsid} {text}");
            assert_eq!(decode(*ccsid, &unhex(hex)), *text, "decode {ccsid}");
        }
        for (ccsid, hex, text) in DECODE_UNI {
            assert_eq!(decode(*ccsid, &unhex(hex)), *text, "{ccsid}");
            assert_eq!(encode(*ccsid, text), unhex(hex), "{ccsid}");
        }
    }

    #[test]
    fn spanish_specifics() {
        // 284: Ñ em 0x7B; 1145 é 284 com euro em 0x9F
        assert_eq!(decode(284, &[0x7B, 0x6A]), "Ññ");
        assert_eq!(decode(1145, &[0x9F]), "€");
        assert_eq!(encode(284, "€"), [0x3F]);
        // CCSID desconhecido cai no 37
        assert_eq!(decode(9999, &[0xC1]), "A");
    }
}
