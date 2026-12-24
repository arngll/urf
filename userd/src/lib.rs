// SPDX-License-Identifier: ISC

mod sessions;
mod table;

use tonic::transport::Server;
use tonic::transport::server::Router;
use user_api::v1::sessions_server::SessionsServer;

pub fn router() -> Router {
    let sessions = sessions::Sessions { table: table::Table::spawn() };
    Server::builder().add_service(SessionsServer::new(sessions))
}

#[cfg(any(test, feature = "test-util"))]
pub mod test_util;
