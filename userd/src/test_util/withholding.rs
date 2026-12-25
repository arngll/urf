// SPDX-License-Identifier: ISC

use std::task::{Context, Poll};

use tokio::sync::mpsc;
use tonic::body::Body;
use tonic::codegen::{BoxFuture, Service, http};
use tonic::server::NamedService;

#[derive(Clone)]
pub(super) struct Withholding<S> {
    pub(super) service: S,
    pub(super) withheld: &'static [&'static str],
    pub(super) asking: mpsc::UnboundedSender<String>,
}

impl<S: NamedService> NamedService for Withholding<S> {
    const NAME: &'static str = S::NAME;
}

impl<S> Service<http::Request<Body>> for Withholding<S>
where
    S: Service<http::Request<Body>>,
    S::Response: 'static,
    S::Error: 'static,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = BoxFuture<S::Response, S::Error>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.service.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        let method = request.uri().path().rsplit('/').next().unwrap_or_default().to_owned();
        let withheld = self.withheld.contains(&method.as_str());
        let _ = self.asking.send(method);
        if withheld {
            return Box::pin(std::future::pending());
        }
        Box::pin(self.service.call(request))
    }
}
