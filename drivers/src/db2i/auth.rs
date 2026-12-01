//! Cifra da senha para o "start server" (AS400ImplRemote.getPassword do jt400).
//!
//! Nível 0/1 (QPWDLVL): DES com token; 2/3: SHA-1; 4: PBKDF2-HMAC-SHA512 + SHA-512.

use des::Des;
use des::cipher::{Array, BlockCipherEncrypt, KeyInit};
use sha1::{Digest, Sha1};
use sha2::{Sha256, Sha512};

use super::ccsid;

const SEQUENCE: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];

/// Usuário em EBCDIC (37), maiúsculo, completado com brancos até 10 bytes.
pub fn user_ebcdic(user: &str) -> Result<[u8; 10], String> {
    let u = user.to_uppercase();
    if u.is_empty() || u.chars().count() > 10 {
        return Err(format!("usuário inválido para IBM i: '{user}' (1 a 10 caracteres)"));
    }
    let mut out = [0x40u8; 10];
    let b = ccsid::encode(37, &u);
    out[..b.len()].copy_from_slice(&b);
    Ok(out)
}

/// Senha substituta conforme o nível de senha do servidor.
pub fn encrypt_password(level: u8, user: &str, password: &str, client_seed: &[u8; 8], server_seed: &[u8; 8]) -> Result<Vec<u8>, String> {
    let uid = user_ebcdic(user)?;
    if level < 2 {
        // senha que começa com dígito ganha um Q na frente
        let mut pw = password.to_string();
        if pw.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            pw.insert(0, 'Q');
        }
        if pw.chars().count() > 10 {
            return Err("senha longa demais para QPWDLVL 0/1 (máx. 10)".into());
        }
        let mut pwe = [0x40u8; 10];
        let b = ccsid::encode(37, &pw.to_uppercase());
        pwe[..b.len()].copy_from_slice(&b);
        let token = des_token(&uid, &pwe);
        return Ok(des_substitute(&uid, &token, &SEQUENCE, client_seed, server_seed).to_vec());
    }
    if password.is_empty() || password.starts_with('*') {
        return Err("senha vazia ou iniciada por '*' não é aceita".into());
    }
    let uid16 = utf16be(&ccsid::decode(37, &uid));
    if level < 4 {
        // SHA-1: brancos (e NUL / espaço ideográfico) do fim não entram
        let pw = password.trim_end_matches(['\u{0}', ' ', '\u{3000}']);
        let token = Sha1::new().chain_update(&uid16).chain_update(utf16be(pw)).finalize();
        let sub = Sha1::new()
            .chain_update(token)
            .chain_update(server_seed)
            .chain_update(client_seed)
            .chain_update(&uid16)
            .chain_update(SEQUENCE)
            .finalize();
        return Ok(sub.to_vec());
    }
    // nível 4: sal = SHA-256(usuário (10) + últimos 4 caracteres da senha), em UTF-16BE
    let user10: Vec<u16> = format!("{:<10}", user.to_uppercase()).encode_utf16().take(10).collect();
    let pw16: Vec<u16> = password.encode_utf16().collect();
    let mut salt_src = user10.clone();
    salt_src.extend_from_slice(&pw16[pw16.len().saturating_sub(4)..]);
    while salt_src.len() < 14 {
        salt_src.push(b' ' as u16);
    }
    let salt = Sha256::digest(units_be(&salt_src));
    // o PBEKeySpec do Java converte os chars da senha em UTF-8
    let mut token = [0u8; 64];
    pbkdf2::pbkdf2_hmac::<Sha512>(password.as_bytes(), &salt, 10022, &mut token);
    let sub = Sha512::new()
        .chain_update(token)
        .chain_update(server_seed)
        .chain_update(client_seed)
        .chain_update(units_be(&user10))
        .chain_update(SEQUENCE)
        .finalize();
    Ok(sub.to_vec())
}

fn utf16be(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn units_be(u: &[u16]) -> Vec<u8> {
    u.iter().flat_map(|x| x.to_be_bytes()).collect()
}

fn enc_des(key: &[u8; 8], data: &[u8; 8]) -> [u8; 8] {
    let c = Des::new(&Array(*key));
    let mut b = Array(*data);
    c.encrypt_block(&mut b);
    b.0
}

fn xor8(a: &[u8], b: &[u8]) -> [u8; 8] {
    std::array::from_fn(|i| a[i] ^ b[i])
}

/// Soma de dois números big-endian de 8 bytes (addArray do jt400).
fn add8(a: &[u8; 8], b: &[u8; 8]) -> [u8; 8] {
    let x = u64::from_be_bytes(*a).wrapping_add(u64::from_be_bytes(*b));
    x.to_be_bytes()
}

fn ebcdic_len(s: &[u8]) -> usize {
    s.iter().take(10).position(|&c| c == 0x40 || c == 0).unwrap_or(s.len().min(10))
}

/// XOR com 0x55 e desloca 1 bit à esquerda (xorWith0x55andLshift).
fn xor55_shift(b: &mut [u8; 10]) {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[..8]);
    let x = u64::from_be_bytes(v) ^ 0x5555_5555_5555_5555;
    b[..8].copy_from_slice(&(x << 1).to_be_bytes());
}

/// generateToken: usuário e senha em EBCDIC, brancos à direita.
fn des_token(user: &[u8; 10], password: &[u8; 10]) -> [u8; 8] {
    let mut w1 = *user;
    if ebcdic_len(user) > 8 {
        // dobra os caracteres 9 e 10 do usuário nos 8 primeiros
        w1[0] ^= w1[8] & 0xC0;
        w1[1] ^= (w1[8] & 0x30) << 2;
        w1[2] ^= (w1[8] & 0x0C) << 4;
        w1[3] ^= (w1[8] & 0x03) << 6;
        w1[4] ^= w1[9] & 0xC0;
        w1[5] ^= (w1[9] & 0x30) << 2;
        w1[6] ^= (w1[9] & 0x0C) << 4;
        w1[7] ^= (w1[9] & 0x03) << 6;
    }
    let uid8: [u8; 8] = w1[..8].try_into().unwrap();
    let len = ebcdic_len(password);
    let mut w2 = [0x40u8; 10];
    if len > 8 {
        let mut w3 = [0x40u8; 10];
        w2[..8].copy_from_slice(&password[..8]);
        w3[..len - 8].copy_from_slice(&password[8..len]);
        xor55_shift(&mut w2);
        xor55_shift(&mut w3);
        let t2 = enc_des(&w2[..8].try_into().unwrap(), &uid8);
        let t3 = enc_des(&w3[..8].try_into().unwrap(), &uid8);
        xor8(&t2, &t3)
    } else {
        w2[..len].copy_from_slice(&password[..len]);
        xor55_shift(&mut w2);
        enc_des(&w2[..8].try_into().unwrap(), &uid8)
    }
}

/// generatePasswordSubstitute (MAC DES com as sementes).
fn des_substitute(user: &[u8; 10], token: &[u8; 8], seq: &[u8; 8], client_seed: &[u8; 8], server_seed: &[u8; 8]) -> [u8; 8] {
    let rdrseq = add8(seq, server_seed);
    let e1 = enc_des(token, &rdrseq);
    let e2 = enc_des(token, &xor8(&e1, client_seed));
    let d3 = xor8(&xor8(user, &rdrseq), &e2);
    let e3 = enc_des(token, &d3);
    let mut second = [0x40u8; 8];
    second[0] = user[8];
    second[1] = user[9];
    let d4 = xor8(&xor8(&rdrseq, &second), &e3);
    let e4 = enc_des(token, &d4);
    enc_des(token, &xor8(seq, &e4))
}

#[cfg(test)]
mod tests {
    use super::super::vectors::PASSWORDS;
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn all_levels_match_jt400() {
        for (lvl, user, pw, cs, ss, expected) in PASSWORDS {
            let cs: [u8; 8] = unhex(cs).try_into().unwrap();
            let ss: [u8; 8] = unhex(ss).try_into().unwrap();
            let got = encrypt_password(*lvl, user, pw, &cs, &ss).unwrap();
            assert_eq!(got, unhex(expected), "nível {lvl} usuário {user} senha {pw}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        let s = [0u8; 8];
        assert!(encrypt_password(0, "u", "12345678901", &s, &s).is_err());
        assert!(encrypt_password(2, "u", "*x", &s, &s).is_err());
        assert!(encrypt_password(4, "u", "", &s, &s).is_err());
        assert!(user_ebcdic("ELEVENCHARS").is_err());
    }
}
