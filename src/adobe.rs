//! What Photoshop's kinds of files have in common: how numbers and texts
//! are written, how pixels are packed, and the "descriptors" that hold the
//! settings of anything newer than the format itself.

use crate::tiles::IRect;

/// The bytes of a part of the file, taken off from the front. Numbers have
/// their large end first.
#[derive(Clone, Copy)]
pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (head, rest) = self.0.split_at_checked(n).ok_or("the file ends too soon")?;
        self.0 = rest;
        Ok(head)
    }

    pub fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    /// A length, which the format for large files has more room for.
    pub fn length(&mut self, large: bool) -> Result<usize, String> {
        if large {
            let n = u64::from_be_bytes(self.take(8)?.try_into().unwrap());
            usize::try_from(n).map_err(|_| "a length makes no sense".to_owned())
        } else {
            Ok(self.u32()? as usize)
        }
    }

    pub fn part(&mut self, large: bool) -> Result<Bytes<'a>, String> {
        let n = self.length(large)?;
        Ok(Bytes(self.take(n)?))
    }

    pub fn rect(&mut self) -> Result<IRect, String> {
        let (y0, x0, y1, x1) = (self.i32()?, self.i32()?, self.i32()?, self.i32()?);
        Ok(IRect::new(x0, y0, x1, y1))
    }
}

/// Unpack rows that each begin with how many times to repeat what.
pub fn unpack_bits(packed: &[u8], row: usize, out: &mut Vec<u8>) -> Result<(), String> {
    let end = out.len() + row;
    let mut b = Bytes(packed);
    while out.len() < end {
        match b.u8()? as i8 {
            -128 => {}
            n if n < 0 => {
                let v = b.u8()?;
                out.resize(out.len() + (1 - n as i32) as usize, v);
            }
            n => out.extend(b.take(n as usize + 1)?),
        }
    }
    out.truncate(end);
    Ok(())
}

impl<'a> Bytes<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    /// A text of two bytes a letter, with how many there are before it.
    pub fn text(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let data = self.take(n.checked_mul(2).ok_or("a length makes no sense")?)?;
        let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
        Ok(String::from_utf16_lossy(&units))
    }

    /// A short text of one byte a letter.
    pub fn short_text(&mut self) -> Result<String, String> {
        let n = self.u8()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).trim_end_matches('\0').to_owned())
    }

    /// The name of something: four letters, or a longer one.
    fn id(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(if n == 0 { 4 } else { n })?).trim_end().to_owned())
    }
}

/// Anything a descriptor can hold.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    /// All kinds of numbers, whatever they count.
    Number(f64),
    Text(String),
    /// One of a few choices.
    Choice(String),
    Object(Object),
    List(Vec<Value>),
    Raw(Vec<u8>),
    /// A number with what it counts, and a choice with what it is a choice
    /// of: only to be written. Read, they are a number and a choice, but for
    /// one in points, which are not as large everywhere.
    Unit(&'static [u8; 4], f64),
    /// A number that is never written as a whole one.
    Real(f64),
    Of(&'static str, &'static str),
    /// Something that is of no use here.
    Other,
}

/// Named values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Object {
    pub class: String,
    pub items: Vec<(String, Value)>,
}

/// How deep they can lie within one another.
const DEEPEST: usize = 64;

impl Object {
    /// Read one, with the version number that goes before the outermost.
    pub fn read(b: &mut Bytes) -> Result<Object, String> {
        if b.u32()? != 16 {
            return Err("its settings are of a kind that is not known".to_owned());
        }
        Object::read_bare(b, 0)
    }

    fn read_bare(b: &mut Bytes, depth: usize) -> Result<Object, String> {
        b.text()?;
        let class = b.id()?;
        let count = b.u32()?;
        let mut items = Vec::new();
        for _ in 0..count {
            let name = b.id()?;
            items.push((name, Value::read(b, depth)?));
        }
        Ok(Object { class, items })
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.items.iter().find(|i| i.0 == name).map(|i| &i.1)
    }

    pub fn number(&self, name: &str) -> Option<f32> {
        self.get(name)?.number()
    }

    /// Whether something is so. What is not said is not.
    pub fn is(&self, name: &str) -> bool {
        self.get(name) == Some(&Value::Bool(true))
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Text(v) | Value::Choice(v) => Some(v),
            _ => None,
        }
    }

    pub fn object(&self, name: &str) -> Option<&Object> {
        match self.get(name)? {
            Value::Object(v) => Some(v),
            _ => None,
        }
    }

    /// The objects in a list.
    pub fn objects(&self, name: &str) -> impl Iterator<Item = &Object> {
        let list = match self.get(name) {
            Some(Value::List(v)) => &v[..],
            _ => &[],
        };
        list.iter().filter_map(|v| if let Value::Object(o) = v { Some(o) } else { None })
    }
}

impl Value {
    pub fn number(&self) -> Option<f32> {
        match self {
            Value::Number(v) | Value::Unit(_, v) if v.is_finite() => Some(*v as f32),
            _ => None,
        }
    }

    fn read(b: &mut Bytes, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return Err("its settings lie too deep within one another".to_owned());
        }
        Ok(match b.take(4)? {
            b"Objc" | b"GlbO" => Value::Object(Object::read_bare(b, depth + 1)?),
            b"VlLs" => {
                let n = b.u32()?;
                let mut list = Vec::new();
                for _ in 0..n {
                    list.push(Value::read(b, depth + 1)?);
                }
                Value::List(list)
            }
            b"doub" => Value::Number(b.f64()?),
            b"UntF" => match (b.take(4)?, b.f64()?) {
                (b"#Pnt", v) => Value::Unit(b"#Pnt", v),
                (_, v) => Value::Number(v),
            },
            b"UnFl" => {
                b.take(4)?;
                Value::Number(f32::from_bits(b.u32()?) as f64)
            }
            b"TEXT" => Value::Text(b.text()?),
            b"enum" => {
                b.id()?;
                Value::Choice(b.id()?)
            }
            b"long" => Value::Number(b.i32()? as f64),
            b"comp" => {
                b.take(8)?;
                Value::Other
            }
            b"bool" => Value::Bool(b.u8()? != 0),
            b"type" | b"GlbC" => {
                b.text()?;
                b.id()?;
                Value::Other
            }
            b"alis" | b"Pth " => {
                b.part(false)?;
                Value::Other
            }
            b"tdta" => Value::Raw(b.part(false)?.0.to_vec()),
            b"obj " => {
                reference(b)?;
                Value::Other
            }
            other => return Err(format!("its settings have a “{}” in them", String::from_utf8_lossy(other))),
        })
    }
}

/// Step over what names something else in a document.
fn reference(b: &mut Bytes) -> Result<(), String> {
    for _ in 0..b.u32()? {
        let kind = b.take(4)?;
        b.text()?;
        b.id()?;
        match kind {
            b"prop" => drop(b.id()?),
            b"Enmr" => {
                b.id()?;
                b.id()?;
            }
            b"rele" | b"Idnt" | b"indx" => drop(b.u32()?),
            b"name" => drop(b.text()?),
            _ => {}
        }
    }
    Ok(())
}

/// Writes descriptors, as Photoshop does.
pub mod made {
    use super::*;

    fn id(out: &mut Vec<u8>, name: &str) {
        if name.len() <= 4 {
            out.extend([0; 4]);
            out.extend(format!("{name:4}").bytes());
        } else {
            out.extend((name.len() as u32).to_be_bytes());
            out.extend(name.bytes());
        }
    }

    pub fn text(out: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
        out.extend((units.len() as u32).to_be_bytes());
        units.iter().for_each(|u| out.extend(u.to_be_bytes()));
    }

    fn value(out: &mut Vec<u8>, v: &Value) {
        match v {
            Value::Bool(v) => out.extend([b"bool".as_slice(), &[*v as u8]].concat()),
            Value::Number(v) if v.fract() == 0.0 && v.abs() < 1e9 => out.extend([b"long".as_slice(), &(*v as i32).to_be_bytes()].concat()),
            Value::Number(v) | Value::Real(v) => out.extend([b"doub".as_slice(), &v.to_be_bytes()].concat()),
            Value::Text(v) => {
                out.extend(b"TEXT");
                text(out, v);
            }
            Value::Choice(v) => {
                out.extend(b"enum");
                id(out, "BlnM");
                id(out, v);
            }
            Value::Unit(unit, v) => out.extend([b"UntF".as_slice(), *unit, &v.to_be_bytes()].concat()),
            Value::Of(kind, v) => {
                out.extend(b"enum");
                id(out, kind);
                id(out, v);
            }
            Value::Object(v) => {
                out.extend(b"Objc");
                object(out, v);
            }
            Value::List(v) => {
                out.extend(b"VlLs");
                out.extend((v.len() as u32).to_be_bytes());
                v.iter().for_each(|v| value(out, v));
            }
            Value::Raw(v) => {
                out.extend(b"tdta");
                out.extend((v.len() as u32).to_be_bytes());
                out.extend(v);
            }
            Value::Other => out.extend([b"comp".as_slice(), &[0; 8]].concat()),
        }
    }

    pub fn object(out: &mut Vec<u8>, o: &Object) {
        text(out, "");
        id(out, &o.class);
        out.extend((o.items.len() as u32).to_be_bytes());
        for (name, v) in &o.items {
            id(out, name);
            match v {
                // The parts of a colour are never whole numbers to Photoshop,
                // nor are the points of a curve.
                Value::Number(v) if matches!(o.class.as_str(), "RGBC" | "CrPt" | "warp") => {
                    out.extend([b"doub".as_slice(), &v.to_be_bytes()].concat())
                }
                _ => value(out, v),
            }
        }
    }

    pub fn obj<const N: usize>(class: &str, items: [(&str, Value); N]) -> Object {
        Object { class: class.to_owned(), items: items.map(|(n, v)| (n.to_owned(), v)).to_vec() }
    }
}

#[cfg(test)]
mod tests {
    use super::made::{obj, object};
    use super::*;

    #[test]
    fn a_descriptor_is_read_as_it_was_written() {
        let inner = obj("sampledBrush", [("Dmtr", Value::Number(12.5)), ("Nm", Value::Text("Ünïque".to_owned()))]);
        let whole = obj(
            "null",
            [
                ("Brsh", Value::List(vec![Value::Object(inner), Value::Other])),
                ("useTexture", Value::Bool(true)),
                ("Md", Value::Choice("linearBurn".to_owned())),
                ("data", Value::Raw(vec![1, 2, 3])),
            ],
        );
        let mut out = 16u32.to_be_bytes().to_vec();
        object(&mut out, &whole);
        assert_eq!(Object::read(&mut Bytes(&out)).unwrap(), whole);
        assert_eq!(whole.objects("Brsh").next().unwrap().number("Dmtr"), Some(12.5));
        assert!((0..out.len()).all(|n| Object::read(&mut Bytes(&out[..n])).is_err()));
    }
}
