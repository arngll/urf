// SPDX-License-Identifier: ISC

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::sync::RwLock;
use tonic::Status;
use tonic::body::Body;
use tonic::codegen::Service;
use tonic::codegen::http::{Request, Response};
use tonic::server::NamedService;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    Closed,
}

#[derive(Clone)]
pub(super) struct Gate(Arc<RwLock<State>>);

impl Gate {
    pub(super) fn open() -> Self {
        Self(Arc::new(RwLock::new(State::Open)))
    }

    pub(super) async fn close(&self) {
        *self.0.write().await = State::Closed;
    }

    pub(super) fn guards<S>(&self, inner: S) -> Gated<S> {
        Gated { gate: self.clone(), inner }
    }
}

#[derive(Clone)]
pub(super) struct Gated<S> {
    gate: Gate,
    inner: S,
}

impl<S: NamedService> NamedService for Gated<S> {
    const NAME: &'static str = S::NAME;
}

type Answer = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;

impl<S> Service<Request<Body>> for Gated<S>
where
    S: Service<Request<Body>, Response = Response<Body>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    type Response = Response<Body>;
    type Error = Infallible;
    type Future = Answer;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request<Body>) -> Answer {
        let gate = self.gate.0.clone();
        let waiting = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, waiting);
        Box::pin(async move {
            let state = gate.read_owned().await;
            if *state == State::Closed {
                return Ok(Status::unavailable("the station is shutting down").into_http());
            }
            let serving = tokio::spawn(async move {
                let answered = inner.call(request).await;
                drop(state);
                answered
            });
            serving.await.unwrap_or_else(|e| {
                log::error!("a request was not answered: {e}");
                Ok(Status::internal("the request was not answered").into_http())
            })
        })
    }
}
