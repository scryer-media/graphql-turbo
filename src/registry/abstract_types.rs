// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the objects of an interface say, for those who only see the interface.

use super::{MetaType, Registry};

impl Registry {
    /// Marks the arguments of an interface as secret that are so for one of the types
    /// that implement it: a value that is written for the interface goes to these.
    pub(super) fn inherit_secrets(&mut self) {
        let mut secrets = Vec::new();
        for (name, interfaces) in &self.implements {
            let fields = self.types.get(name).and_then(MetaType::fields);
            for (field, meta) in fields.into_iter().flatten() {
                for (argument, _) in meta.args.iter().filter(|(_, value)| value.is_secret) {
                    let found = interfaces.iter().cloned();
                    secrets.extend(found.map(|of| (of, field.clone(), argument.clone())));
                }
            }
        }
        for (interface, field, argument) in secrets {
            if let Some(MetaType::Interface { fields, .. }) = self.types.get_mut(&interface)
                && let Some(field) = fields.get_mut(&field)
                && let Some(argument) = field.args.get_mut(&argument)
            {
                argument.is_secret = true;
            }
        }
    }
}
