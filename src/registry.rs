//! Lossless, JSON-serializable dump and restore of a registry key tree.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use winreg::enums::RegType;
use winreg::{RegKey, RegValue};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", content = "data")]
pub enum Data {
    Sz(String),
    ExpandSz(String),
    MultiSz(Vec<String>),
    Dword(u32),
    Qword(u64),
    /// Any other type, kept as raw bytes (hex) with the numeric registry type.
    Binary {
        vtype: u32,
        hex: String,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Value {
    pub name: String,
    #[serde(flatten)]
    pub data: Data,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct KeyDump {
    pub values: Vec<Value>,
    pub subkeys: Vec<(String, KeyDump)>,
}

impl KeyDump {
    pub fn value(&self, name: &str) -> Option<&Data> {
        self.values
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case(name))
            .map(|v| &v.data)
    }

    pub fn string(&self, name: &str) -> Option<&str> {
        match self.value(name)? {
            Data::Sz(s) | Data::ExpandSz(s) => Some(s),
            _ => None,
        }
    }

    pub fn subkey(&self, name: &str) -> Option<&KeyDump> {
        self.subkeys
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, k)| k)
    }
}

fn utf16(bytes: &[u8]) -> Vec<u16> {
    (0..bytes.len() / 2)
        .map(|i| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
        .collect()
}

fn to_utf16_bytes(units: impl Iterator<Item = u16>) -> Vec<u8> {
    units.flat_map(|u| u.to_le_bytes()).collect()
}

fn from_raw(v: &RegValue) -> Data {
    match v.vtype {
        RegType::REG_SZ | RegType::REG_EXPAND_SZ => {
            let mut u = utf16(&v.bytes);
            while u.last() == Some(&0) {
                u.pop();
            }
            let s = String::from_utf16_lossy(&u);
            if v.vtype == RegType::REG_SZ {
                Data::Sz(s)
            } else {
                Data::ExpandSz(s)
            }
        }
        RegType::REG_MULTI_SZ => {
            let mut u = utf16(&v.bytes);
            while u.last() == Some(&0) {
                u.pop();
            }
            let items = if u.is_empty() {
                vec![]
            } else {
                u.split(|c| *c == 0).map(String::from_utf16_lossy).collect()
            };
            Data::MultiSz(items)
        }
        RegType::REG_DWORD if v.bytes.len() == 4 => {
            Data::Dword(u32::from_le_bytes(v.bytes[..4].try_into().unwrap()))
        }
        RegType::REG_QWORD if v.bytes.len() == 8 => {
            Data::Qword(u64::from_le_bytes(v.bytes[..8].try_into().unwrap()))
        }
        _ => Data::Binary {
            vtype: v.vtype.clone() as u32,
            hex: v.bytes.iter().map(|b| format!("{b:02x}")).collect(),
        },
    }
}

fn vtype_from(n: u32) -> RegType {
    match n {
        0 => RegType::REG_NONE,
        1 => RegType::REG_SZ,
        2 => RegType::REG_EXPAND_SZ,
        4 => RegType::REG_DWORD,
        5 => RegType::REG_DWORD_BIG_ENDIAN,
        6 => RegType::REG_LINK,
        7 => RegType::REG_MULTI_SZ,
        8 => RegType::REG_RESOURCE_LIST,
        9 => RegType::REG_FULL_RESOURCE_DESCRIPTOR,
        10 => RegType::REG_RESOURCE_REQUIREMENTS_LIST,
        11 => RegType::REG_QWORD,
        _ => RegType::REG_BINARY,
    }
}

fn to_raw(d: &Data) -> Result<RegValue<'static>> {
    let sz = |s: &str| to_utf16_bytes(s.encode_utf16().chain([0]));
    Ok(match d {
        Data::Sz(s) => RegValue {
            bytes: sz(s).into(),
            vtype: RegType::REG_SZ,
        },
        Data::ExpandSz(s) => RegValue {
            bytes: sz(s).into(),
            vtype: RegType::REG_EXPAND_SZ,
        },
        Data::MultiSz(items) => {
            let mut units: Vec<u16> = Vec::new();
            for i in items {
                units.extend(i.encode_utf16());
                units.push(0);
            }
            units.push(0);
            if items.is_empty() {
                units.push(0);
            }
            RegValue {
                bytes: to_utf16_bytes(units.into_iter()).into(),
                vtype: RegType::REG_MULTI_SZ,
            }
        }
        Data::Dword(n) => RegValue {
            bytes: n.to_le_bytes().to_vec().into(),
            vtype: RegType::REG_DWORD,
        },
        Data::Qword(n) => RegValue {
            bytes: n.to_le_bytes().to_vec().into(),
            vtype: RegType::REG_QWORD,
        },
        Data::Binary { vtype, hex } => {
            anyhow::ensure!(hex.len() % 2 == 0, "odd-length hex in backup");
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect::<Result<Vec<u8>, _>>()
                .context("invalid hex in backup")?;
            RegValue {
                bytes: bytes.into(),
                vtype: vtype_from(*vtype),
            }
        }
    })
}

/// Recursively read `key`, skipping direct subkeys named in `skip`.
pub fn dump(key: &RegKey, skip: &[&str]) -> Result<KeyDump> {
    let mut out = KeyDump::default();
    for v in key.enum_values() {
        let (name, raw) = v?;
        out.values.push(Value {
            name,
            data: from_raw(&raw),
        });
    }
    for name in key.enum_keys() {
        let name = name?;
        if skip.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let sub = key.open_subkey(&name)?;
        out.subkeys.push((name, dump(&sub, &[])?));
    }
    Ok(out)
}

/// Write `d` into `key` (values and subkeys), creating subkeys as needed.
pub fn write(key: &RegKey, d: &KeyDump) -> Result<()> {
    for v in &d.values {
        key.set_raw_value(&v.name, &to_raw(&v.data)?)
            .with_context(|| format!("writing value '{}'", v.name))?;
    }
    for (name, sub) in &d.subkeys {
        let (k, _) = key.create_subkey(name)?;
        write(&k, sub)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_roundtrip() {
        let cases = vec![
            Data::Sz("C:\\a b\\c.exe".into()),
            Data::ExpandSz("%SystemRoot%\\x".into()),
            Data::MultiSz(vec!["A=1".into(), "B=2".into()]),
            Data::MultiSz(vec![]),
            Data::Dword(0xdead_beef),
            Data::Qword(1 << 40),
            Data::Binary {
                vtype: 3,
                hex: "00ff10".into(),
            },
        ];
        for c in cases {
            assert_eq!(from_raw(&to_raw(&c).unwrap()), c);
        }
    }
}
