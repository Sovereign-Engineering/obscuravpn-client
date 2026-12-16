mod hqc256;
mod kem;
mod proto;

use crate::quicwg::PresharedKey;
use crate::userspace_tcp::{IpPacketIo, UserspaceTcpError, with_userspace_tcp_stream};
use boringtun::x25519::{PublicKey, StaticSecret};
use hyper_util::rt::tokio::TokioIo;
use kem::{HybridKem, KemError};
use proto::{EphemeralPeerRequestV1, EphemeralPeerResponseV1, PostQuantumRequestV1, PostQuantumResponseV1, REGISTER_PEER_V1_PATH};
use rand::rngs::OsRng;
use std::future::ready;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;
use thiserror::Error;
use tokio::io::DuplexStream;
use tokio::time::{Instant, timeout};
use tonic::transport::Endpoint;
use tower::service_fn;

const MULLVAD_TUNNEL_CONFIG_SERVICE: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 64, 0, 1), 1337);
const MULLVAD_TUNNEL_CONFIG_SERVICE_URI: &str = "http://10.64.0.1:1337";

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_LEN: usize = 32 * 1024;

pub(crate) struct MullvadEphemeralPeer {
    pub(crate) private_key: StaticSecret,
    pub(crate) preshared_key: PresharedKey,
}

#[derive(Debug, Error)]
pub enum MullvadEphemeralPeerError {
    #[error("tunnel config service connect failed: {0}")]
    GrpcConnect(tonic::transport::Error),
    #[error("tunnel config service returned error: {0}")]
    GrpcStatus(Box<tonic::Status>),
    #[error("key encapsulation: {0}")]
    Kem(#[from] KemError),
    #[error("response has no post-quantum part")]
    NoPostQuantumResponse,
    #[error("could not reach tunnel config service: {0}")]
    Tcp(#[from] UserspaceTcpError),
    #[error("no complete response from tunnel config service after {}s", .0.as_secs())]
    Timeout(Duration),
}

pub(crate) async fn negotiate_mullvad_ephemeral_peer(
    packet_io: &mut (impl IpPacketIo + Send),
    tunnel_ip: Ipv4Addr,
    parent_public_key: &PublicKey,
) -> Result<MullvadEphemeralPeer, MullvadEphemeralPeerError> {
    let start = Instant::now();
    let private_key = StaticSecret::random_from_rng(OsRng);
    let (kem, kem_pubkeys) = HybridKem::generate();
    let request = EphemeralPeerRequestV1 {
        wg_parent_pubkey: parent_public_key.as_bytes().to_vec(),
        wg_ephemeral_peer_pubkey: PublicKey::from(&private_key).as_bytes().to_vec(),
        post_quantum: Some(PostQuantumRequestV1 { kem_pubkeys }),
    };
    tracing::info!(
        message_id = "Iovr1lG6",
        config_service = %MULLVAD_TUNNEL_CONFIG_SERVICE,
        key_generation_ms = start.elapsed().as_millis(),
        "requesting ephemeral peer from tunnel config service"
    );

    let call = with_userspace_tcp_stream(packet_io, tunnel_ip, MULLVAD_TUNNEL_CONFIG_SERVICE, |stream| {
        register_ephemeral_peer_grpc(stream, request)
    });
    let EphemeralPeerResponseV1 { post_quantum } = timeout(EXCHANGE_TIMEOUT, call)
        .await
        .map_err(|_| MullvadEphemeralPeerError::Timeout(EXCHANGE_TIMEOUT))???;

    let PostQuantumResponseV1 { ciphertexts } = post_quantum.ok_or(MullvadEphemeralPeerError::NoPostQuantumResponse)?;
    let preshared_key = kem.decapsulate(&ciphertexts)?;
    tracing::info!(
        message_id = "W39fO6aT",
        elapsed_ms = start.elapsed().as_millis(),
        "received ephemeral peer from tunnel config service"
    );
    Ok(MullvadEphemeralPeer { private_key, preshared_key })
}

async fn register_ephemeral_peer_grpc(
    stream: DuplexStream,
    request_body: EphemeralPeerRequestV1,
) -> Result<EphemeralPeerResponseV1, MullvadEphemeralPeerError> {
    let mut stream = Some(TokioIo::new(stream));
    let channel = Endpoint::from_static(MULLVAD_TUNNEL_CONFIG_SERVICE_URI)
        .connect_with_connector(service_fn(move |_| {
            ready(
                stream
                    .take()
                    .ok_or_else(|| io::Error::other("config service stream was already consumed")),
            )
        }))
        .await
        .map_err(MullvadEphemeralPeerError::GrpcConnect)?;

    let mut grpc = tonic::client::Grpc::new(channel).max_decoding_message_size(MAX_RESPONSE_LEN);
    grpc.ready().await.map_err(MullvadEphemeralPeerError::GrpcConnect)?;

    let path = http::uri::PathAndQuery::from_static(REGISTER_PEER_V1_PATH);
    let codec = tonic_prost::ProstCodec::<EphemeralPeerRequestV1, EphemeralPeerResponseV1>::default();
    grpc.unary(tonic::Request::new(request_body), path, codec)
        .await
        .map(|response| response.into_inner())
        .map_err(|status| MullvadEphemeralPeerError::GrpcStatus(Box::new(status)))
}
