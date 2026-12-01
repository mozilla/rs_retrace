// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::hash::BuildHasher;

use hashbrown::{DefaultHashBuilder, HashTable};

use crate::Method;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Name(u32);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct MethodId(u32);

#[derive(Debug)]
struct Signature {
    class: Name,
    name: Name,
    return_type: Name,
    parameters_end: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Symbols {
    hasher: DefaultHashBuilder,
    // All names, concatenated. Name `i` ends at `name_ends[i]`.
    text: String,
    name_ends: Vec<u32>,
    name_index: HashTable<Name>,
    signatures: Vec<Signature>,
    parameters: Vec<Name>,
}

impl Symbols {
    pub fn name(&self, id: Name) -> &str {
        name(&self.text, &self.name_ends, id)
    }

    pub fn find(&self, name: &str) -> Option<Name> {
        self.name_index
            .find(self.hasher.hash_one(name), |&id| self.name(id) == name)
            .copied()
    }

    fn intern_name(&mut self, name: &str) -> Name {
        let hash = self.hasher.hash_one(name);
        if let Some(&id) = self.name_index.find(hash, |&id| self.name(id) == name) {
            return id;
        }
        let id = Name(self.name_ends.len().try_into().expect("too many names"));
        self.text.push_str(name);
        self.name_ends
            .push(self.text.len().try_into().expect("names are too long"));
        let (text, ends, hasher) = (&self.text, &self.name_ends, &self.hasher);
        self.name_index
            .insert_unique(hash, id, |&id| hasher.hash_one(self::name(text, ends, id)));
        id
    }

    fn shrink_to_fit(&mut self) {
        self.text.shrink_to_fit();
        self.name_ends.shrink_to_fit();
        self.name_index
            .shrink_to_fit(|&id| self.hasher.hash_one(name(&self.text, &self.name_ends, id)));
        self.signatures.shrink_to_fit();
        self.parameters.shrink_to_fit();
    }

    fn signature(&self, id: MethodId) -> (Name, Name, Name, &[Name]) {
        let index = id.0 as usize;
        let signature = &self.signatures[index];
        let start = if index == 0 {
            0
        } else {
            self.signatures[index - 1].parameters_end as usize
        };
        (
            signature.class,
            signature.name,
            signature.return_type,
            &self.parameters[start..signature.parameters_end as usize],
        )
    }

    pub fn method(&self, id: MethodId) -> MethodView<'_> {
        let (class, name, return_type, parameters) = self.signature(id);
        MethodView {
            class,
            name: self.name(name),
            return_type: self.name(return_type),
            parameters,
            symbols: self,
        }
    }
}

fn name<'a>(text: &'a str, ends: &[u32], id: Name) -> &'a str {
    let index = id.0 as usize;
    let start = match index {
        0 => 0,
        _ => ends[index - 1] as usize,
    };
    &text[start..ends[index] as usize]
}

#[derive(Clone, Copy)]
pub(crate) struct MethodView<'a> {
    pub class: Name,
    pub name: &'a str,
    pub return_type: &'a str,
    parameters: &'a [Name],
    symbols: &'a Symbols,
}

impl<'a> MethodView<'a> {
    pub fn class_name(&self) -> &'a str {
        self.symbols.name(self.class)
    }

    pub fn parameters(&self) -> impl ExactSizeIterator<Item = &'a str> + '_ {
        self.parameters.iter().map(|&id| self.symbols.name(id))
    }

    pub fn to_owned(self) -> Method {
        Method {
            class: self.class_name().into(),
            name: self.name.into(),
            return_type: self.return_type.into(),
            parameters: self.parameters().map(str::to_owned).collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct SymbolBuilder {
    symbols: Symbols,
    signature_index: HashTable<MethodId>,
    parameters: Vec<Name>,
}

impl SymbolBuilder {
    pub fn finish(mut self) -> Symbols {
        self.symbols.shrink_to_fit();
        self.symbols
    }

    pub fn name(&self, id: Name) -> &str {
        self.symbols.name(id)
    }

    pub fn intern(&mut self, name: &str) -> Name {
        self.symbols.intern_name(name)
    }

    pub fn method(&self, id: MethodId) -> MethodView<'_> {
        self.symbols.method(id)
    }

    pub fn intern_method(
        &mut self,
        class: Name,
        name: &str,
        return_type: &str,
        parameters: &str,
    ) -> Option<MethodId> {
        let name = self.intern(name);
        let return_type = self.intern(return_type);
        self.parameters.clear();
        if !parameters.is_empty() {
            let bytes = parameters.as_bytes();
            let mut start = 0;
            let ends = memchr::memchr_iter(b',', bytes).chain(std::iter::once(bytes.len()));
            for parameter in ends.map(|end| {
                let parameter = crate::mapping::trim(&parameters[start..end]);
                start = end + 1;
                parameter
            }) {
                if parameter.is_empty() || crate::mapping::contains_whitespace(parameter) {
                    return None;
                }
                self.parameters.push(self.symbols.intern_name(parameter));
            }
        }

        let symbols = &mut self.symbols;
        let parameters = &self.parameters;
        let key = (class, name, return_type, parameters.as_slice());
        let hash = symbols.hasher.hash_one(key);
        if let Some(&id) = self
            .signature_index
            .find(hash, |&id| key == symbols.signature(id))
        {
            return Some(id);
        }

        let id = MethodId(
            symbols
                .signatures
                .len()
                .try_into()
                .expect("too many methods"),
        );
        symbols.parameters.extend_from_slice(parameters);
        symbols.signatures.push(Signature {
            class,
            name,
            return_type,
            parameters_end: symbols
                .parameters
                .len()
                .try_into()
                .expect("too many parameters"),
        });
        self.signature_index.insert_unique(hash, id, |&id| {
            symbols.hasher.hash_one(symbols.signature(id))
        });
        Some(id)
    }
}
