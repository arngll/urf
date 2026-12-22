// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::io::Errno;
use rustix::process::Uid;
use urf::types::station;

use crate::config::User;
use crate::socket::Privilege;

#[derive(Clone)]
pub(crate) struct Handle(Arc<Mutex<Table>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Table {
    pub(crate) users: Vec<User>,
    pub(crate) policy: Policy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Policy {
    #[default]
    Allow = 0,
    Block = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Add(User),
    Remove(station::Id),
    Policy(Policy),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Association {
    Address(station::Id),
    AnyAddress,
    Refused,
}

impl Handle {
    pub(crate) fn new(users: Vec<User>) -> Self {
        Self(Arc::new(Mutex::new(Table { users, policy: Policy::default() })))
    }

    pub(crate) fn table(&self) -> Table {
        self.locked().clone()
    }

    pub(crate) fn of(&self, uid: Uid, privilege: Privilege) -> Association {
        let table = self.locked();
        match (table.users.iter().find(|user| user.uid == uid), table.policy, privilege) {
            (Some(user), _, _) => Association::Address(user.id),
            (None, Policy::Block, Privilege::Unprivileged) => Association::Refused,
            (None, Policy::Block, Privilege::Privileged) | (None, Policy::Allow, _) => {
                Association::AnyAddress
            }
        }
    }

    pub(crate) fn uid(&self, id: station::Id) -> Option<Uid> {
        self.locked().users.iter().find(|user| user.id == id).map(|user| user.uid)
    }

    pub(crate) fn change(&self, change: Change) -> Result<(), Errno> {
        let mut table = self.locked();
        match change {
            Change::Add(user) => table.add(user),
            Change::Remove(id) => table.remove(id),
            Change::Policy(policy) => {
                table.policy = policy;
                Ok(())
            }
        }
    }

    fn locked(&self) -> MutexGuard<'_, Table> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Table {
    fn add(&mut self, user: User) -> Result<(), Errno> {
        if self.users.iter().any(|known| known.uid == user.uid) {
            return Err(Errno::EXIST);
        }
        if user.uid.is_root() {
            return Err(Errno::INVAL);
        }
        self.users.insert(0, user);
        Ok(())
    }

    fn remove(&mut self, id: station::Id) -> Result<(), Errno> {
        let newest = self.users.iter().position(|user| user.id == id).ok_or(Errno::NOENT)?;
        self.users.remove(newest);
        Ok(())
    }
}

impl Association {
    pub(crate) fn address_for(
        self,
        given: station::Id,
        refusal: Errno,
    ) -> Result<station::Id, Errno> {
        match self {
            Self::Address(address) => Ok(address),
            Self::AnyAddress => Ok(given),
            Self::Refused => Err(refusal),
        }
    }
}

#[cfg(test)]
mod tests;
