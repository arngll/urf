//! gRPC service implementation.

use std::pin::Pin;

use tokio::sync::broadcast;
use tokio_stream::Stream;
use tokio_stream::wrappers::BroadcastStream;
use tonic::{Request, Response, Status};

use crate::proto;
use crate::proto::modem_server::Modem;

/// The gRPC service implementation.
pub struct ModemService {
    frame_tx: broadcast::Sender<proto::Frame>,
}

impl ModemService {
    pub fn new(frame_tx: broadcast::Sender<proto::Frame>) -> Self {
        Self { frame_tx }
    }
}

#[tonic::async_trait]
impl Modem for ModemService {
    type ReceiveFramesStream = Pin<Box<dyn Stream<Item = Result<proto::Frame, Status>> + Send>>;

    async fn receive_frames(
        &self,
        _req: Request<proto::ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        use tokio_stream::StreamExt;

        let rx = self.frame_tx.subscribe();
        let stream = BroadcastStream::new(rx).filter_map(|result| {
            match result {
                Ok(frame) => Some(Ok(frame)),
                Err(_) => None, // skip lagged messages
            }
        });

        Ok(Response::new(Box::pin(stream)))
    }

    async fn transmit(
        &self,
        _req: Request<proto::TransmitRequest>,
    ) -> Result<Response<proto::TransmitResponse>, Status> {
        // TODO: route to the appropriate channel's TX queue.
        Ok(Response::new(proto::TransmitResponse {
            accepted: false,
            error: "TX not yet implemented".into(),
        }))
    }

    async fn get_channel_stats(
        &self,
        _req: Request<proto::ChannelStatsRequest>,
    ) -> Result<Response<proto::ChannelStatsResponse>, Status> {
        // TODO: collect stats from processing threads.
        Ok(Response::new(proto::ChannelStatsResponse {
            channels: vec![],
        }))
    }

    async fn list_channels(
        &self,
        _req: Request<proto::ListChannelsRequest>,
    ) -> Result<Response<proto::ListChannelsResponse>, Status> {
        // TODO: return configured channels.
        Ok(Response::new(proto::ListChannelsResponse {
            channels: vec![],
        }))
    }
}
