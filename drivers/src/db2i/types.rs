//! Formato das colunas (DBSuperExtendedDataFormat), linhas (DBExtendedData)
//! e conversão dos tipos SQL do IBM i para [`Value`] (SQLDataFactory / SQL*.java).

use dbviwear_core::model::Value;

use super::ccsid;
use super::ds::{be16, be32};
use crate::common::base64;

/// Descrição de uma coluna do resultado.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    /// tipo nativo com o bit de anulável (ímpar = aceita nulo)
    pub sql_type: u16,
    pub length: u32,
    pub scale: u16,
    pub precision: u16,
    pub ccsid: u16,
}

impl Field {
    pub fn base_type(&self) -> u16 {
        self.sql_type & 0xFFFE
    }

    /// Nome do tipo para o cabeçalho do grid.
    pub fn type_name(&self) -> String {
        let (p, s, l) = (self.precision, self.scale, self.length);
        let bin = self.ccsid == 65535;
        match self.base_type() {
            384 => "DATE".into(),
            388 => "TIME".into(),
            392 => "TIMESTAMP".into(),
            396 => "DATALINK".into(),
            404 | 960 => "BLOB".into(),
            408 | 964 => "CLOB".into(),
            412 | 968 => "DBCLOB".into(),
            448 if bin => format!("VARCHAR({}) FOR BIT DATA", l.saturating_sub(2)),
            448 => format!("VARCHAR({})", l.saturating_sub(2)),
            452 if bin => format!("CHAR({l}) FOR BIT DATA"),
            452 => format!("CHAR({l})"),
            456 => "LONG VARCHAR".into(),
            464 => format!("VARGRAPHIC({})", l.saturating_sub(2) / 2),
            468 => format!("GRAPHIC({})", l / 2),
            472 => "LONG VARGRAPHIC".into(),
            480 if l == 4 => "REAL".into(),
            480 => "DOUBLE".into(),
            484 => format!("DECIMAL({p},{s})"),
            488 => format!("NUMERIC({p},{s})"),
            492 => "BIGINT".into(),
            496 => "INTEGER".into(),
            500 => "SMALLINT".into(),
            904 => "ROWID".into(),
            908 => format!("VARBINARY({})", l.saturating_sub(2)),
            912 => format!("BINARY({l})"),
            988 | 2452 => "XML".into(),
            996 => format!("DECFLOAT({p})"),
            2436 => "BOOLEAN".into(),
            t => format!("TIPO {t}"),
        }
    }
}

/// Formato super estendido (code point 0x3812), pedido com o indicador 0xF2.
pub fn parse_format(b: &[u8]) -> Result<Vec<Field>, String> {
    let n = be32(b, 4) as usize;
    if b.len() < 16 + n * 48 {
        return Err("formato de dados truncado".into());
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let f = 16 + i * 48;
        // primeira informação variável (0x3840 = nome); o deslocamento é relativo ao campo
        let mut name = String::new();
        let var_start = f + be32(b, f + 32) as usize;
        let var_len = be32(b, f + 36) as usize;
        let mut o = var_start;
        while o + 8 <= (var_start + var_len).min(b.len()) {
            let ll = be32(b, o) as usize;
            if ll < 8 || o + ll > b.len() {
                break;
            }
            if be16(b, o + 4) == 0x3840 {
                name = ccsid::decode(be16(b, o + 6), &b[o + 8..o + ll]);
                break;
            }
            o += ll;
        }
        out.push(Field {
            name,
            sql_type: be16(b, f + 2),
            length: be32(b, f + 4),
            scale: be16(b, f + 8),
            precision: be16(b, f + 10),
            ccsid: be16(b, f + 12),
        });
    }
    Ok(out)
}

/// Bloco de linhas (code point 0x380E): cabeçalho de 20 bytes, indicadores, linhas.
pub struct RowBlock<'a> {
    b: &'a [u8],
    pub rows: usize,
    cols: usize,
    ind_size: usize,
    row_size: usize,
}

impl<'a> RowBlock<'a> {
    pub fn parse(b: &'a [u8]) -> Result<Self, String> {
        let rb = Self {
            rows: be32(b, 4) as usize,
            cols: be16(b, 8) as usize,
            ind_size: be16(b, 10) as usize,
            row_size: be32(b, 16) as usize,
            b,
        };
        if b.len() < 20 || b.len() < rb.data_offset() + rb.rows * rb.row_size {
            return Err("bloco de linhas truncado".into());
        }
        Ok(rb)
    }

    fn data_offset(&self) -> usize {
        20 + self.rows * self.cols * self.ind_size
    }

    pub fn is_null(&self, row: usize, col: usize) -> bool {
        self.ind_size != 0 && (be16(self.b, 20 + self.ind_size * (row * self.cols + col)) as i16) < 0
    }

    pub fn row(&self, row: usize) -> &'a [u8] {
        let s = self.data_offset() + row * self.row_size;
        &self.b[s..s + self.row_size]
    }
}

/// Localizadores de LOB da linha: (coluna, handle), sem os nulos.
pub fn locators(fields: &[Field], rb: &RowBlock, row: usize) -> Vec<(usize, u32)> {
    let data = rb.row(row);
    let mut off = 0usize;
    let mut out = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let len = f.length as usize;
        if matches!(f.base_type(), 960 | 964 | 968) && !rb.is_null(row, i) && len >= 4 && data.len() >= off + 4 {
            out.push((i, be32(data, off)));
        }
        off += len;
    }
    out
}

/// Valor de um LOB lido pelo localizador. `total` (em caracteres no DBCLOB) maior que o
/// lido: marca o corte.
pub fn decode_lob(f: &Field, ccsid: u16, b: &[u8], total: u64) -> Value {
    let unit = if f.base_type() == 968 { 2 } else { 1 };
    let cut = total > (b.len() / unit) as u64;
    let cc = if ccsid == 0 { f.ccsid } else { ccsid };
    match f.base_type() {
        960 => Value::Bytes(base64(b)),
        964 if f.ccsid == 65535 => Value::Bytes(base64(b)),
        964 | 968 => {
            let mut s = if unit == 2 { graphic(cc, b) } else { text(cc, b) };
            if cut {
                s.push_str(&format!(" [... {total} no total]"));
            }
            Value::Text(s)
        }
        _ => Value::Text("[LOB]".into()),
    }
}

/// Decodifica uma linha inteira (campos contíguos, cada um com o comprimento do formato).
pub fn decode_row(fields: &[Field], rb: &RowBlock, row: usize) -> Vec<Value> {
    let data = rb.row(row);
    let mut off = 0usize;
    fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let len = f.length as usize;
            let raw = data.get(off..off + len).unwrap_or(&[]);
            off += len;
            if rb.is_null(row, i) { Value::Null } else { decode_value(f, raw) }
        })
        .collect()
}

fn text(ccsid: u16, b: &[u8]) -> String {
    ccsid::decode(if ccsid == 0 { ccsid::FALLBACK } else { ccsid }, b)
}

/// Converte um valor cru para [`Value`], seguindo o SQLDataFactory do jt400.
pub fn decode_value(f: &Field, raw: &[u8]) -> Value {
    let bin = f.ccsid == 65535;
    let var = |n: usize| -> &[u8] {
        let l = (be16(raw, 0) as usize).min(raw.len().saturating_sub(2));
        let l = (l * n).min(raw.len().saturating_sub(2));
        &raw[2..2 + l]
    };
    let lob = |unit: usize| -> Option<&[u8]> {
        let l = be32(raw, 0) as usize * unit;
        raw.get(4..4 + l)
    };
    match f.base_type() {
        // data/hora vêm como texto no formato ISO pedido nos atributos
        384 => Value::Text(text(f.ccsid, raw)),
        388 => Value::Text(text(f.ccsid, raw).replace('.', ":")),
        392 => Value::Text(timestamp(&text(f.ccsid, raw))),
        396 => Value::Text(text(f.ccsid, var(1))),
        448 | 456 if bin => Value::Bytes(base64(var(1))),
        448 | 456 => Value::Text(text(f.ccsid, var(1))),
        452 if bin => Value::Bytes(base64(raw)),
        452 => Value::Text(text(f.ccsid, raw)),
        464 | 472 if bin => Value::Bytes(base64(var(2))),
        464 | 472 => Value::Text(graphic(f.ccsid, var(2))),
        468 if bin => Value::Bytes(base64(raw)),
        468 => Value::Text(graphic(f.ccsid, raw)),
        480 if raw.len() == 4 => Value::Float(f32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as f64),
        480 => Value::Float(f64::from_be_bytes(raw[..8].try_into().unwrap_or([0; 8]))),
        484 => packed(raw, f.precision as usize, f.scale as usize).map_or_else(bad, Value::Text),
        488 => zoned(raw, f.scale as usize).map_or_else(bad, Value::Text),
        492 => binary_int(i64::from_be_bytes(raw[..8].try_into().unwrap_or([0; 8])), f.scale),
        496 => binary_int(be32(raw, 0) as i32 as i64, f.scale),
        500 => binary_int(be16(raw, 0) as i16 as i64, f.scale),
        904 | 908 => Value::Bytes(base64(var(1))),
        912 => Value::Bytes(base64(raw)),
        404 => lob(1).map_or_else(|| Value::Text("[LOB]".into()), |b| Value::Bytes(base64(b))),
        408 if bin => lob(1).map_or_else(|| Value::Text("[LOB]".into()), |b| Value::Bytes(base64(b))),
        408 => lob(1).map_or_else(|| Value::Text("[LOB]".into()), |b| Value::Text(text(f.ccsid, b))),
        412 => lob(2).map_or_else(|| Value::Text("[LOB]".into()), |b| Value::Text(graphic(f.ccsid, b))),
        // TODO: buscar o conteúdo pelo localizador (FUNCTIONID_RETRIEVE_LOB_DATA)
        960 | 964 | 968 => Value::Text("[LOB]".into()),
        988 | 2452 => Value::Text("[XML]".into()),
        996 => decfloat(raw).map_or_else(bad, Value::Text),
        2436 => Value::Bool(raw.first().is_some_and(|&b| b != 0xF0)),
        t => Value::Text(format!("[tipo {t}]")),
    }
}

fn bad(e: String) -> Value {
    Value::Text(format!("[{e}]"))
}

/// GRAPHIC: só Unicode (1200/13488) tem conversão.
// TODO: CCSIDs DBCS (835, 4396, 16684…) — hoje lidos como UTF-16
fn graphic(ccsid: u16, b: &[u8]) -> String {
    ccsid::decode(if ccsid::is_unicode(ccsid) { ccsid } else { 13488 }, b)
}

/// yyyy-mm-dd-hh.mm.ss.ffffff -> yyyy-mm-dd hh:mm:ss.ffffff
fn timestamp(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    if b.len() >= 19 && b[10] == '-' && b[13] == '.' && b[16] == '.' {
        let mut out: String = b[..10].iter().collect();
        out.push(' ');
        out.extend(&b[11..13]);
        out.push(':');
        out.extend(&b[14..16]);
        out.push(':');
        out.extend(&b[17..]);
        return out;
    }
    s.to_string()
}

fn binary_int(v: i64, scale: u16) -> Value {
    if scale == 0 {
        return Value::Int(v);
    }
    Value::Text(place_point(v < 0, &v.unsigned_abs().to_string(), scale as usize))
}

/// Põe o ponto decimal, como BigDecimal.toPlainString (sem "-0").
fn place_point(neg: bool, digits: &str, scale: usize) -> String {
    let d = digits.trim_start_matches('0');
    let mut d = if d.len() < scale + 1 { format!("{}{d}", "0".repeat(scale + 1 - d.len())) } else { d.to_string() };
    if scale > 0 {
        d.insert(d.len() - scale, '.');
    }
    let zero = d.bytes().all(|c| c == b'0' || c == b'.');
    if neg && !zero { format!("-{d}") } else { d }
}

/// Decimal compactado (AS400PackedDecimal.toObject).
pub fn packed(raw: &[u8], precision: usize, scale: usize) -> Result<String, String> {
    let size = precision / 2 + 1;
    let b = raw.get(..size).ok_or("decimal truncado")?;
    let sign = b[size - 1] & 0x0F;
    let neg = match sign {
        0x0B | 0x0D => true,
        0x0A | 0x0C | 0x0E | 0x0F => false,
        _ => return Err(format!("sinal de decimal inválido {sign:X}")),
    };
    let mut digits = String::with_capacity(size * 2);
    for (i, &x) in b.iter().enumerate() {
        for (k, nib) in [x >> 4, x & 0x0F].into_iter().enumerate() {
            if i == size - 1 && k == 1 {
                continue; // sinal
            }
            if nib > 9 {
                return Err(format!("dígito de decimal inválido {nib:X}"));
            }
            digits.push((b'0' + nib) as char);
        }
    }
    Ok(place_point(neg, &digits, scale))
}

/// Decimal zonado (AS400ZonedDecimal.toObject): sinal na zona do último byte.
pub fn zoned(raw: &[u8], scale: usize) -> Result<String, String> {
    let last = *raw.last().ok_or("numérico vazio")?;
    let neg = match last >> 4 {
        0x0B | 0x0D => true,
        0x0A | 0x0C | 0x0E | 0x0F => false,
        z => return Err(format!("sinal de numérico inválido {z:X}")),
    };
    let mut digits = String::with_capacity(raw.len());
    for &x in raw {
        let d = x & 0x0F;
        if d > 9 {
            return Err(format!("dígito de numérico inválido {d:X}"));
        }
        digits.push((b'0' + d) as char);
    }
    Ok(place_point(neg, &digits, scale))
}

/// Declet DPD (10 bits) -> 3 dígitos (IEEE 754-2008, codificação densa).
fn dpd(d: u32) -> u32 {
    let bit = |n: u32| (d >> n) & 1;
    let (p, q, r, s, t, u, v, w, x, y) = (bit(9), bit(8), bit(7), bit(6), bit(5), bit(4), bit(3), bit(2), bit(1), bit(0));
    let (a, b, c) = if v == 0 {
        (4 * p + 2 * q + r, 4 * s + 2 * t + u, 4 * w + 2 * x + y)
    } else {
        match (w, x) {
            (0, 0) => (4 * p + 2 * q + r, 4 * s + 2 * t + u, 8 + y),
            (0, 1) => (4 * p + 2 * q + r, 8 + u, 4 * s + 2 * t + y),
            (1, 0) => (8 + r, 4 * s + 2 * t + u, 4 * p + 2 * q + y),
            _ => match (s, t) {
                (0, 0) => (8 + r, 8 + u, 4 * p + 2 * q + y),
                (0, 1) => (8 + r, 4 * p + 2 * q + u, 8 + y),
                (1, 0) => (4 * p + 2 * q + r, 8 + u, 8 + y),
                _ => (8 + r, 8 + u, 8 + y),
            },
        }
    };
    a * 100 + b * 10 + c
}

/// DECFLOAT(16|34) em DPD -> texto no estilo BigDecimal.toString do Java.
pub fn decfloat(raw: &[u8]) -> Result<String, String> {
    let (ecbits, declets, bias) = match raw.len() {
        8 => (8u32, 5usize, 398i64),
        16 => (12, 11, 6176),
        n => return Err(format!("DECFLOAT de {n} bytes")),
    };
    let v = raw.iter().fold(0u128, |acc, &b| (acc << 8) | b as u128);
    let total = raw.len() as u32 * 8;
    let neg = (v >> (total - 1)) & 1 == 1;
    let comb = ((v >> (total - 6)) & 0x1F) as u32;
    if comb == 0x1F {
        return Ok(if (v >> (total - 7)) & 1 == 1 { "SNaN" } else { "NaN" }.into());
    }
    if comb == 0x1E {
        return Ok(if neg { "-Infinity" } else { "Infinity" }.into());
    }
    let (emsb, lead) = if comb >> 3 == 0b11 { ((comb >> 1) & 0b11, 8 + (comb & 1)) } else { (comb >> 3, comb & 0b111) };
    let econt = ((v >> (total - 6 - ecbits)) & ((1 << ecbits) - 1)) as i64;
    let exp = ((emsb as i64) << ecbits | econt) - bias;
    let mut digits = lead.to_string();
    for i in (0..declets).rev() {
        digits.push_str(&format!("{:03}", dpd(((v >> (i * 10)) & 0x3FF) as u32)));
    }
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    Ok(java_big_decimal(neg && digits != "0", digits, -exp))
}

/// BigDecimal.toString: notação simples quando escala >= 0 e expoente ajustado >= -6.
fn java_big_decimal(neg: bool, digits: &str, scale: i64) -> String {
    let sign = if neg { "-" } else { "" };
    let adjusted = -scale + (digits.len() as i64 - 1);
    if scale >= 0 && adjusted >= -6 {
        return format!("{sign}{}", place_point(false, digits, scale as usize));
    }
    let mut m = digits[..1].to_string();
    if digits.len() > 1 {
        m.push('.');
        m.push_str(&digits[1..]);
    }
    format!("{sign}{m}E{}{adjusted}", if adjusted >= 0 { "+" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::super::ds::DbReply;
    use super::super::vectors::{DECFLOAT, PACKED, REPLY_ROWS, REPLY_ROWS_DATA, REPLY_ROWS_FIELDS, ZONED};
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn packed_matches_jt400() {
        for (p, s, hex, txt) in PACKED {
            assert_eq!(packed(&unhex(hex), *p as usize, *s as usize).unwrap(), *txt, "{p},{s} {hex}");
        }
        assert!(packed(&[0x12, 0x31], 3, 0).is_err());
    }

    #[test]
    fn zoned_matches_jt400() {
        for (_, s, hex, txt) in ZONED {
            assert_eq!(zoned(&unhex(hex), *s as usize).unwrap(), *txt, "{hex}");
        }
    }

    #[test]
    fn decfloat_matches_jt400() {
        for (_, hex, txt) in DECFLOAT {
            assert_eq!(decfloat(&unhex(hex)).unwrap(), *txt, "{hex}");
        }
    }

    #[test]
    fn rows_reply_matches_jt400() {
        let r = DbReply::parse(unhex(REPLY_ROWS)).unwrap();
        let fields = parse_format(r.param(0x3812).unwrap()).unwrap();
        let got: Vec<_> = fields.iter().map(|f| (f.name.as_str(), f.sql_type, f.length, f.scale, f.precision, f.ccsid)).collect();
        assert_eq!(got, REPLY_ROWS_FIELDS);
        let (rec, nrows, stride, ind, first) = REPLY_ROWS_DATA;
        assert_eq!(fields.iter().map(|f| f.length).sum::<u32>(), rec);
        let (start, _) = r.param_offset(0x380E).unwrap();
        let rb = RowBlock::parse(r.param(0x380E).unwrap()).unwrap();
        assert_eq!(rb.rows as u32, nrows);
        assert_eq!(rb.row_size as u32, stride);
        assert_eq!(start + rb.data_offset(), first as usize);
        assert_eq!(rb.is_null(1, 1), ind < 0);
        assert_eq!(
            decode_row(&fields, &rb, 0),
            vec![Value::Int(1), Value::Text("Ñandú".into()), Value::Text("-123.45".into()), Value::Text("abc".into())]
        );
        assert_eq!(decode_row(&fields, &rb, 1), vec![Value::Int(-2), Value::Null, Value::Text("0.07".into()), Value::Text("xyz".into())]);
        assert_eq!(fields[2].type_name(), "DECIMAL(7,2)");
        assert_eq!(fields[1].type_name(), "VARCHAR(10)");
    }

    #[test]
    fn scalar_types() {
        let f = |t: u16, len: u32, scale: u16, ccsid: u16| Field { name: String::new(), sql_type: t, length: len, scale, precision: 9, ccsid };
        assert_eq!(decode_value(&f(500, 2, 0, 0), &[0xFF, 0xFE]), Value::Int(-2));
        assert_eq!(decode_value(&f(496, 4, 2, 0), &(-12345i32).to_be_bytes()), Value::Text("-123.45".into()));
        assert_eq!(decode_value(&f(492, 8, 0, 0), &i64::MIN.to_be_bytes()), Value::Int(i64::MIN));
        assert_eq!(decode_value(&f(480, 8, 0, 0), &2.5f64.to_be_bytes()), Value::Float(2.5));
        assert_eq!(decode_value(&f(480, 4, 0, 0), &1.5f32.to_be_bytes()), Value::Float(1.5));
        assert_eq!(decode_value(&f(452, 3, 0, 65535), &[1, 2, 3]), Value::Bytes("AQID".into()));
        assert_eq!(decode_value(&f(448, 6, 0, 65535), &[0, 2, 0xFF, 0, 9, 9]), Value::Bytes("/wA=".into()));
        assert_eq!(decode_value(&f(908, 6, 0, 65535), &[0, 1, 0xFF, 0, 0, 0]), Value::Bytes("/w==".into()));
        // GRAPHIC/VARGRAPHIC em UTF-16
        assert_eq!(decode_value(&f(464, 8, 0, 1200), &[0, 2, 0, 0xD1, 0, 0x61, 0, 0]), Value::Text("Ña".into()));
        assert_eq!(decode_value(&f(468, 4, 0, 13488), &[0, 0x41, 0x20, 0xAC]), Value::Text("A€".into()));
        // data/hora ISO em EBCDIC 284
        let ts = ccsid::encode(284, "2024-02-29-13.45.07.123456");
        assert_eq!(decode_value(&f(392, 26, 0, 284), &ts), Value::Text("2024-02-29 13:45:07.123456".into()));
        let t = ccsid::encode(284, "13.45.07");
        assert_eq!(decode_value(&f(388, 8, 0, 284), &t), Value::Text("13:45:07".into()));
        let d = ccsid::encode(1145, "2024-02-29");
        assert_eq!(decode_value(&f(384, 10, 0, 1145), &d), Value::Text("2024-02-29".into()));
        // CLOB pequeno inline (comprimento de 4 bytes) e BLOB
        let mut clob = 3u32.to_be_bytes().to_vec();
        clob.extend(ccsid::encode(284, "Ñu!"));
        clob.extend([0, 0]);
        assert_eq!(decode_value(&f(408, 9, 0, 284), &clob), Value::Text("Ñu!".into()));
        let mut dbclob = 1u32.to_be_bytes().to_vec();
        dbclob.extend([0x20, 0xAC, 0, 0]);
        assert_eq!(decode_value(&f(412, 8, 0, 13488), &dbclob), Value::Text("€".into()));
        assert_eq!(decode_value(&f(404, 8, 0, 65535), &[0, 0, 0, 2, 7, 8, 0, 0]), Value::Bytes("Bwg=".into()));
        assert_eq!(decode_value(&f(964, 4, 0, 284), &[0, 0, 0, 1]), Value::Text("[LOB]".into()));
        // localizadores: handle de 4 bytes na posição do campo; nulo fica de fora
        let fields = [f(496, 4, 0, 0), f(964, 4, 0, 284), f(960, 4, 0, 65535)];
        let mut b = vec![0u8; 20];
        b[4..8].copy_from_slice(&2u32.to_be_bytes());
        b[8..10].copy_from_slice(&3u16.to_be_bytes());
        b[10..12].copy_from_slice(&2u16.to_be_bytes());
        b[16..20].copy_from_slice(&12u32.to_be_bytes());
        b.extend([0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0, 0]); // indicadores: linha 2, coluna 2 nula
        b.extend([0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0, 9, 0, 0, 0, 2, 0, 0, 0, 8, 0, 0, 0, 0]);
        let rb = RowBlock::parse(&b).unwrap();
        assert_eq!(locators(&fields, &rb, 0), vec![(1, 7), (2, 9)]);
        assert_eq!(locators(&fields, &rb, 1), vec![(2, 0)]);
        // conteúdo: texto no CCSID da resposta, corte marcado; BLOB em base64
        assert_eq!(decode_lob(&fields[1], 1208, b"{\"a\":1}", 7), Value::Text("{\"a\":1}".into()));
        assert_eq!(decode_lob(&fields[1], 0, &ccsid::encode(284, "ab"), 5), Value::Text("ab [... 5 no total]".into()));
        assert_eq!(decode_lob(&fields[2], 0, &[1, 2], 2), Value::Bytes(base64(&[1, 2])));
        assert_eq!(decode_value(&f(2436, 1, 0, 0), &[0xF1]), Value::Bool(true));
        assert_eq!(decode_value(&f(2436, 1, 0, 0), &[0xF0]), Value::Bool(false));
        assert_eq!(decode_value(&f(904, 42, 0, 65535), &[0, 1, 0xAB]), Value::Bytes("qw==".into()));
    }

    #[test]
    fn big_decimal_text() {
        assert_eq!(java_big_decimal(false, "1", 7), "1E-7");
        assert_eq!(java_big_decimal(false, "1", 6), "0.000001");
        assert_eq!(java_big_decimal(true, "123", -2), "-1.23E+4");
        assert_eq!(place_point(true, "000", 1), "0.0");
    }
}
