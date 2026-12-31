// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much of a hub each client has, so that none has all of it.
//!
//! Topics and groups are bounded, and it is the clients who make them. Each counts for a client
//! for as long as that has a subscription in it, whoever made it. A client that has its share
//! makes no other one, but it can always go to one where somebody else is, which takes no room
//! from anyone. So a client without subscriptions has nothing, and what it has left is not its
//! own any more though others are still there.
//!
//! To come and to go takes the same time however much there is.

use std::{
    collections::hash_map,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use crate::{budget::connection::Connection, hash::HashMap};

/// Who a subscriber is of: a WebSocket connection. Its address is not that of another one for
/// as long as this is there.
#[derive(Clone)]
pub(super) struct Client(Arc<Connection>);

impl Client {
    pub(super) const fn connection(connection: Arc<Connection>) -> Self {
        Self(connection)
    }
}

impl PartialEq for Client {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Client {}

impl Hash for Client {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).addr().hash(state);
    }
}

/// In how many topics of a hub each client is.
pub(super) struct Clients {
    topics: Mutex<HashMap<Client, usize>>,
    /// How many a client may have to make another one.
    max: usize,
}

/// A topic that a client is in, until this is dropped. That locks the [`Clients`].
pub(super) struct Charge {
    clients: Arc<Clients>,
    client: Client,
}

impl Clients {
    pub(super) fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            topics: Mutex::default(),
            max,
        })
    }

    fn topics(&self) -> MutexGuard<'_, HashMap<Client, usize>> {
        self.topics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts one more topic. `None` if nobody else is in it, and the client has its share.
    pub(super) fn charge(self: &Arc<Self>, client: &Client, has_others: bool) -> Option<Charge> {
        let mut topics = self.topics();
        let count = topics.get(client).copied().unwrap_or_default();
        if count >= self.max && !has_others {
            return None;
        }
        topics.insert(client.clone(), count + 1);
        Some(Charge {
            clients: self.clone(),
            client: client.clone(),
        })
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        let _gone;
        let mut topics = self.clients.topics();
        if let hash_map::Entry::Occupied(mut count) = topics.entry(self.client.clone()) {
            *count.get_mut() -= 1;
            if *count.get() == 0 {
                _gone = count.remove_entry();
            }
        }
        if topics.is_empty() {
            *topics = HashMap::default();
        }
    }
}
