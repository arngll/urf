// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v0 as v1;

use super::{Caller, Circuit, Error, Established, Handle, Listen, is};

const WAIT: Duration = Duration::from_millis(500);

pub struct Listener {
    handle: Handle,
    request: v1::ListenRequest,
    listener: v1::Listener,
    calls: Option<tonic::Streaming<v1::CallsEvent>>,
    generation: u64,
}

impl Listener {
    pub(super) async fn open(handle: Handle, on: Listen) -> Result<Self, Error> {
        let request = v1::ListenRequest::from(&on);
        let generation = handle.generation();
        let listener = listen(&handle, &request).await?;
        Ok(Self { handle, request, listener, calls: None, generation })
    }

    pub async fn next(&mut self) -> Held {
        loop {
            if let Some(held) = self.call().await {
                return held;
            }
        }
    }

    async fn call(&mut self) -> Option<Held> {
        if self.handle.generation() != self.generation {
            self.relisten().await;
        }
        let Some(calls) = self.calls.as_mut() else {
            self.calls = self.calls().await;
            return None;
        };
        match calls.message().await {
            Ok(Some(v1::CallsEvent { event: Some(v1::calls_event::Event::Held(held)) })) => {
                self.held(held)
            }
            Ok(Some(_)) => None,
            Ok(None) | Err(_) => {
                self.calls = None;
                tokio::time::sleep(WAIT).await;
                None
            }
        }
    }

    fn held(&self, held: v1::Held) -> Option<Held> {
        let caller = held.caller.as_ref().map(Caller::try_from);
        match caller {
            Some(Ok(caller)) => Some(Held {
                handle: self.handle.clone(),
                circuit: held.circuit,
                number: held.number,
                caller,
            }),
            Some(Err(why)) => {
                log::warn!("a held call cannot be named: {why}");
                None
            }
            None => None,
        }
    }

    async fn calls(&self) -> Option<tonic::Streaming<v1::CallsEvent>> {
        let request = v1::CallsRequest { listener: Some(self.listener.clone()) };
        let opened = self
            .handle
            .retrying(|mut client| {
                let request = request.clone();
                async move { client.calls(request).await.map(tonic::Response::into_inner) }
            })
            .await;
        match opened {
            Ok(calls) => Some(calls),
            Err(Error::Status(status)) if is(&status, v1::ErrorReason::UnknownDescriptor) => {
                self.handle.reregister().await.ok();
                None
            }
            Err(why) => {
                log::debug!("waiting for calls: {why}");
                tokio::time::sleep(WAIT).await;
                None
            }
        }
    }

    async fn relisten(&mut self) {
        match listen(&self.handle, &self.request).await {
            Ok(listener) => {
                self.listener = listener;
                self.generation = self.handle.generation();
                self.calls = None;
            }
            Err(why) => {
                log::warn!("listening again: {why}");
                tokio::time::sleep(WAIT).await;
            }
        }
    }
}

async fn listen(handle: &Handle, request: &v1::ListenRequest) -> Result<v1::Listener, Error> {
    let reply = handle
        .retrying(|mut client| {
            let request = request.clone();
            async move { client.listen(request).await.map(tonic::Response::into_inner) }
        })
        .await?;
    Ok(reply.listener.unwrap_or_default())
}

impl Drop for Listener {
    fn drop(&mut self) {
        let (handle, listener) = (self.handle.clone(), self.listener.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                handle.close(v1::close_request::Object::Listener(listener)).await
            });
        }
    }
}

pub struct Held {
    handle: Handle,
    circuit: Option<v1::Circuit>,
    number: u64,
    caller: Caller,
}

impl Held {
    pub fn caller(&self) -> &Caller {
        &self.caller
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub async fn accept(mut self) -> Result<Circuit, Error> {
        let circuit = self.circuit.take().unwrap_or_default();
        let request = v1::AcceptRequest { circuit: Some(circuit.clone()), options: None };
        let reply = self
            .handle
            .retrying(|mut client| {
                let request = request.clone();
                async move { client.accept(request).await.map(tonic::Response::into_inner) }
            })
            .await?;
        let established = reply.established.as_ref().map(Established::try_from).transpose()?;
        Circuit::attach(self.handle.clone(), circuit, self.number, established).await
    }

    pub async fn refuse(mut self) {
        if let Some(circuit) = self.circuit.take() {
            refuse(&self.handle, circuit).await;
        }
    }
}

async fn refuse(handle: &Handle, circuit: v1::Circuit) {
    let _ = handle
        .retrying(|mut client| {
            let circuit = circuit.clone();
            async move {
                client.refuse(v1::RefuseRequest { circuit: Some(circuit), protocol: None }).await
            }
        })
        .await;
}

impl Drop for Held {
    fn drop(&mut self) {
        let Some(circuit) = self.circuit.take() else {
            return;
        };
        let handle = self.handle.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { refuse(&handle, circuit).await });
        }
    }
}
