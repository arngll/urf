// SPDX-License-Identifier: ISC

use messagesd::store::Stores;
use urf::station::testing::id;

use crate::Client;

pub(crate) struct Served {
    pub(crate) client: Client,
    pub(crate) stores: Stores,
}

pub(crate) fn served() -> Served {
    let stores = messagesd::test_util::stores();
    let station = messagesd::test_util::station(&id("N7LEM"));
    let socket = messagesd::test_util::socket_on_this_runtime(stores.clone(), station);
    Served { client: Client::over(socket).expect("a client over the socket"), stores }
}
