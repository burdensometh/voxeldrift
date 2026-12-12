use std::collections::BTreeMap;
use std::str::FromStr;
use voxeldrift::{Error, Result};

pub struct Invocation {
    operands: Vec<String>,
    options: BTreeMap<String, Option<String>>,
    repeated: BTreeMap<String, Vec<String>>,
}

impl Invocation {
    pub fn operand(&self, index: usize) -> &str {
        &self.operands[index]
    }

    pub fn value<T: FromStr>(&self, index: usize, label: &str) -> Result<T> {
        convert(self.operand(index), label)
    }

    pub fn flag(&self, name: &str) -> bool {
        matches!(self.options.get(name), Some(None))
    }

    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(Option::as_deref)
    }

    pub fn repeated(&self, name: &str) -> &[String] {
        self.repeated.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn parse_option<T: FromStr>(&self, name: &str) -> Result<Option<T>> {
        self.option(name).map(|value| convert(value, name)).transpose()
    }

    pub fn archive(&self, index: usize) -> Result<voxeldrift::package::Archive<std::fs::File>> {
        voxeldrift::package::Archive::open_path(self.operand(index))
    }
}

fn convert<T: FromStr>(value: &str, label: &str) -> Result<T> {
    value.parse().map_err(|_| Error::contract(format!("invalid {label} {value:?}")))
}

pub fn parse(
    values: impl Iterator<Item = String>,
    count: usize,
    flags: &[&str],
    options: &[&str],
) -> Result<Invocation> {
    parse_repeatable(values, count, flags, options, &[])
}

pub fn parse_repeatable(
    mut values: impl Iterator<Item = String>,
    count: usize,
    flags: &[&str],
    options: &[&str],
    repeatable: &[&str],
) -> Result<Invocation> {
    let mut invocation = Invocation { operands: Vec::new(), options: BTreeMap::new(), repeated: BTreeMap::new() };
    let mut allow_options = true;
    while let Some(word) = values.next() {
        if word == "--" && allow_options {
            allow_options = false;
            continue;
        }
        let option = if allow_options { word.strip_prefix("--") } else { None };
        let Some(name) = option else {
            invocation.operands.push(word);
            continue;
        };
        if invocation.options.contains_key(name) && !repeatable.contains(&name) {
            return Err(Error::contract(format!("duplicate --{name} option")));
        }
        let value = if flags.contains(&name) {
            None
        } else if options.contains(&name) {
            let value = values.next().ok_or_else(|| Error::contract(format!("missing --{name} value")))?;
            if value.starts_with("--") {
                return Err(Error::contract(format!("missing --{name} value")));
            }
            Some(value)
        } else {
            return Err(Error::contract(format!("unsupported --{name} option")));
        };
        if repeatable.contains(&name) {
            if let Some(value) = value.as_ref() {
                invocation.repeated.entry(name.to_owned()).or_default().push(value.clone());
            }
        }
        invocation.options.insert(name.to_owned(), value);
    }
    if invocation.operands.len() != count {
        return Err(Error::contract(format!(
            "expected {count} positional arguments, got {}. Use help for usage",
            invocation.operands.len()
        )));
    }
    Ok(invocation)
}
