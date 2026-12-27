// SPDX-License-Identifier: ISC

use std::path::Path;

use messagesd::store::Stores;
use urf::station::testing::id;

use crate::Client;

pub(crate) struct Served {
    pub(crate) client: Client,
    pub(crate) stores: Stores,
}

pub(crate) fn served() -> Served {
    served_from(messagesd::test_util::stores())
}

pub(crate) fn served_in(storage: &Path) -> Served {
    served_from(Stores::open(storage, &id("N7LEM")).expect("the stores"))
}

fn served_from(stores: Stores) -> Served {
    let station = messagesd::test_util::station(&id("N7LEM"));
    let socket = messagesd::test_util::socket_on_this_runtime(stores.clone(), station);
    Served { client: Client::over(socket).expect("a client over the socket"), stores }
}
