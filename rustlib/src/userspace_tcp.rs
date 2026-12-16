use crate::quicwg::TUNNEL_MTU;
use rand::Rng;
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{Socket, SocketBuffer, State};
use smoltcp::time::Instant as SmoltcpInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpProtocol, Ipv4Packet, TcpPacket};
use std::collections::VecDeque;
use std::future::{Future, pending};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::pin::pin;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex, split};
use tokio::task::coop::consume_budget;
use tokio::time::{Instant, sleep};

const TCP_BUFFER_LEN: usize = 32 * 1024;
const FIRST_EPHEMERAL_PORT: u16 = 49152;

pub(crate) trait IpPacketIo {
    fn send_ip_packet(&mut self, packet: &[u8]);
    fn recv_ip_packet(&mut self) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
}

#[derive(Debug, Error)]
pub enum UserspaceTcpError {
    #[error("could not connect, connection refused or timed out")]
    ConnectFailed,
    #[error("invalid remote tcp endpoint {0}")]
    InvalidRemoteAddr(SocketAddrV4),
    #[error("tunnel local ip {0} is not unicast")]
    NonUnicastLocalIp(Ipv4Addr),
    #[error("tunnel failed: {0}")]
    Tunnel(#[from] io::Error),
}

/// Connect an outbound IPv4 TCP stream to `remote_addr` over `packet_io` and run `use_stream`.
///
/// Returning from `use_stream` aborts the TCP connection immediately with `RST`, discarding any
/// unread or unacknowledged data.
pub(crate) async fn with_userspace_tcp_stream<T, F: Future<Output = T> + Send>(
    packet_io: &mut (impl IpPacketIo + Send),
    local_ip: Ipv4Addr,
    remote_addr: SocketAddrV4,
    use_stream: impl FnOnce(DuplexStream) -> F,
) -> Result<T, UserspaceTcpError> {
    let start = Instant::now();
    let now = || SmoltcpInstant::from_micros(i64::try_from(start.elapsed().as_micros()).unwrap_or(i64::MAX));
    let local_address = IpAddress::Ipv4(local_ip);
    // smoltcp panics in update_ip_addrs if given a non-unicast interface address.
    if !local_address.is_unicast() {
        return Err(UserspaceTcpError::NonUnicastLocalIp(local_ip));
    }
    let remote_address = IpAddress::Ipv4(*remote_addr.ip());
    if !remote_address.is_unicast() || remote_addr.port() == 0 || *remote_addr.ip() == local_ip {
        return Err(UserspaceTcpError::InvalidRemoteAddr(remote_addr));
    }

    let mut device = PacketQueues { received: None, to_send: VecDeque::new() };
    let mut interface_config = Config::new(HardwareAddress::Ip);
    interface_config.random_seed = rand::random();
    let mut interface = Interface::new(interface_config, &mut device, now());
    interface.update_ip_addrs(|addresses| addresses.push(IpCidr::new(local_address, 32)).unwrap());
    interface.routes_mut().add_default_ipv4_route(*remote_addr.ip()).unwrap();

    let mut socket = Socket::new(SocketBuffer::new(vec![0u8; TCP_BUFFER_LEN]), SocketBuffer::new(vec![0u8; TCP_BUFFER_LEN]));
    socket.set_nagle_enabled(false);

    let local_port = rand::thread_rng().gen_range(FIRST_EPHEMERAL_PORT..=u16::MAX);
    let local_addr = SocketAddrV4::new(local_ip, local_port);
    let remote = IpEndpoint::new(remote_address, remote_addr.port());
    socket
        .connect(interface.context(), remote, local_port)
        .map_err(|_| UserspaceTcpError::InvalidRemoteAddr(remote_addr))?;

    let mut sockets = SocketSet::new(Vec::new());
    let socket_handle = sockets.add(socket);

    let (stream, pipe) = duplex(TCP_BUFFER_LEN);
    let (pipe_read, pipe_write) = split(pipe);
    let mut pipe_read = Some(pipe_read);
    let mut pipe_write = Some(pipe_write);
    let mut use_stream = pin!(use_stream(stream));
    let mut outbound = vec![0u8; TCP_BUFFER_LEN];
    let mut established = false;

    loop {
        consume_budget().await;
        let timestamp = now();
        interface.poll(timestamp, &mut device, &mut sockets);
        let socket = sockets.get_mut::<Socket>(socket_handle);
        if pipe_read.is_none() && socket.may_send() {
            socket.close();
            interface.poll(timestamp, &mut device, &mut sockets);
        }
        for packet in device.to_send.drain(..) {
            packet_io.send_ip_packet(&packet);
        }

        let socket = sockets.get_mut::<Socket>(socket_handle);
        match socket.state() {
            State::Listen | State::SynSent | State::SynReceived => {}
            State::Closed if !established => return Err(UserspaceTcpError::ConnectFailed),
            State::Closed => {
                let read_open = pipe_read.take().is_some();
                let write_open = pipe_write.take().is_some();
                if read_open || write_open {
                    tracing::warn!(message_id = "ZQpRv2iV", "userspace tcp connection was reset");
                }
            }
            State::Established | State::FinWait1 | State::FinWait2 | State::CloseWait | State::Closing | State::LastAck | State::TimeWait => {
                established = true
            }
        }
        if established
            && !socket.may_recv()
            && let Some(mut writer) = pipe_write.take()
        {
            _ = writer.shutdown().await;
        }

        let poll_delay = interface
            .poll_delay(timestamp, &sockets)
            .map(|delay| Duration::from_micros(delay.total_micros()));
        let socket = sockets.get_mut::<Socket>(socket_handle);
        let tx_free = if socket.may_send() {
            socket.send_capacity() - socket.send_queue()
        } else {
            0
        };
        let rx_peek = if socket.can_recv() {
            socket.peek(TCP_BUFFER_LEN).unwrap_or(&[])
        } else {
            &[]
        };
        tokio::select! {
            biased;
            output = &mut use_stream => {
                sockets.get_mut::<Socket>(socket_handle).abort();
                interface.poll(now(), &mut device, &mut sockets);
                for packet in device.to_send.drain(..) {
                    packet_io.send_ip_packet(&packet);
                }
                return Ok(output);
            }
            packet = packet_io.recv_ip_packet() => {
                let packet = packet?;
                // Ignore unrelated tunnel packets so smoltcp never replies with RST or ICMP.
                if ipv4_tcp_packet(&packet)
                    .is_some_and(|Ipv4TcpPacket { source, destination, tcp: _ }| source == remote_addr && destination == local_addr)
                {
                    device.received = Some(packet);
                }
            }
            read = async {
                match &mut pipe_read {
                    Some(reader) if tx_free > 0 => reader.read(&mut outbound[..tx_free]).await,
                    Some(_) | None => pending().await,
                }
            } => match read {
                Ok(0) | Err(_) => pipe_read = None,
                Ok(n) => {
                    let sent = sockets.get_mut::<Socket>(socket_handle).send_slice(&outbound[..n]).unwrap();
                    assert_eq!(sent, n);
                }
            },
            written = async {
                match &mut pipe_write {
                    Some(writer) if !rx_peek.is_empty() => writer.write(rx_peek).await,
                    Some(_) | None => pending().await,
                }
            } => match written {
                Ok(n) => sockets.get_mut::<Socket>(socket_handle).recv(|_| (n, ())).unwrap(),
                Err(_) => pipe_write = None,
            },
            () = async {
                match poll_delay {
                    Some(delay) => sleep(delay).await,
                    None => pending().await,
                }
            } => {}
        }
    }
}

struct Ipv4TcpPacket<'a> {
    source: SocketAddrV4,
    destination: SocketAddrV4,
    #[cfg_attr(not(test), expect(dead_code))]
    tcp: TcpPacket<&'a [u8]>,
}

fn ipv4_tcp_packet(packet: &[u8]) -> Option<Ipv4TcpPacket<'_>> {
    let ipv4 = Ipv4Packet::new_checked(packet).ok()?;
    if ipv4.version() != 4 || ipv4.next_header() != IpProtocol::Tcp || ipv4.more_frags() || ipv4.frag_offset() != 0 {
        return None;
    }
    let tcp = TcpPacket::new_checked(ipv4.payload()).ok()?;
    let source = SocketAddrV4::new(ipv4.src_addr(), tcp.src_port());
    let destination = SocketAddrV4::new(ipv4.dst_addr(), tcp.dst_port());
    Some(Ipv4TcpPacket { source, destination, tcp })
}

struct PacketQueues {
    received: Option<Vec<u8>>,
    to_send: VecDeque<Vec<u8>>,
}

struct ReceivedPacket(Vec<u8>);

struct SendQueue<'a>(&'a mut VecDeque<Vec<u8>>);

impl Device for PacketQueues {
    type RxToken<'a> = ReceivedPacket;
    type TxToken<'a> = SendQueue<'a>;

    fn receive(&mut self, _timestamp: SmoltcpInstant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let packet = self.received.take()?;
        Some((ReceivedPacket(packet), SendQueue(&mut self.to_send)))
    }

    fn transmit(&mut self, _timestamp: SmoltcpInstant) -> Option<Self::TxToken<'_>> {
        Some(SendQueue(&mut self.to_send))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = usize::from(TUNNEL_MTU);
        capabilities
    }
}

impl RxToken for ReceivedPacket {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for SendQueue<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0u8; len];
        let result = f(&mut packet);
        self.0.push_back(packet);
        result
    }
}

#[cfg(test)]
#[path = "userspace_tcp_test.rs"]
mod test;
