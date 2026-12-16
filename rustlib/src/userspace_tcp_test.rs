use super::*;
use etherparse::{PacketBuilder, TcpOptionElement};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const CLIENT_IP: Ipv4Addr = Ipv4Addr::new(10, 75, 76, 77);
const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 64, 0, 1), 1337);
const SERVER_INITIAL_SEQ: u32 = 1_000_000;

struct TestPacketLink {
    sender: UnboundedSender<Vec<u8>>,
    receiver: UnboundedReceiver<Vec<u8>>,
}

fn test_packet_link() -> (TestPacketLink, TestPacketLink) {
    let (sender_a, receiver_b) = unbounded_channel();
    let (sender_b, receiver_a) = unbounded_channel();
    (
        TestPacketLink { sender: sender_a, receiver: receiver_a },
        TestPacketLink { sender: sender_b, receiver: receiver_b },
    )
}

impl IpPacketIo for TestPacketLink {
    fn send_ip_packet(&mut self, packet: &[u8]) {
        _ = self.sender.send(packet.to_vec());
    }

    async fn recv_ip_packet(&mut self) -> io::Result<Vec<u8>> {
        self.receiver.recv().await.ok_or_else(|| io::Error::other("test packet link closed"))
    }
}

struct RawRemote {
    link: TestPacketLink,
    client: SocketAddrV4,
    client_seq: u32,
}

impl RawRemote {
    async fn accept(mut link: TestPacketLink) -> Self {
        let syn_packet = link.recv_ip_packet().await.unwrap();
        let Ipv4TcpPacket { source: client, destination, tcp: syn } = ipv4_tcp_packet(&syn_packet).unwrap();
        assert_eq!(destination, SERVER);
        assert!(syn.syn() && !syn.ack());
        assert_eq!(syn.options_summary().unwrap().max_segment_size, Some(TUNNEL_MTU - 40));
        let client_seq = syn.seq_number().0.cast_unsigned().wrapping_add(1);

        let builder = PacketBuilder::ipv4(SERVER.ip().octets(), client.ip().octets(), 64)
            .tcp(SERVER.port(), client.port(), SERVER_INITIAL_SEQ, 65535)
            .syn()
            .ack(client_seq)
            .options(&[TcpOptionElement::MaximumSegmentSize(1460)])
            .unwrap();
        let mut syn_ack = Vec::with_capacity(builder.size(0));
        builder.write(&mut syn_ack, &[]).unwrap();
        link.send_ip_packet(&syn_ack);

        let ack_packet = link.recv_ip_packet().await.unwrap();
        let Ipv4TcpPacket { source: _, destination: _, tcp: ack } = ipv4_tcp_packet(&ack_packet).unwrap();
        assert!(ack.ack() && !ack.syn());

        Self { link, client, client_seq }
    }

    fn send_tcp(&mut self, destination_port: u16, offset: u32, rst: bool, payload: &[u8]) {
        let seq = SERVER_INITIAL_SEQ.wrapping_add(1).wrapping_add(offset);
        let builder = PacketBuilder::ipv4(SERVER.ip().octets(), CLIENT_IP.octets(), 64)
            .tcp(SERVER.port(), destination_port, seq, 65535)
            .ack(self.client_seq);
        let builder = if rst { builder.rst() } else { builder };
        let mut packet = Vec::with_capacity(builder.size(payload.len()));
        builder.write(&mut packet, payload).unwrap();
        self.link.send_ip_packet(&packet);
    }
}

#[tokio::test]
async fn drops_unrelated_packets_caps_outbound_mtu_and_resets_on_done() {
    let mtu = usize::from(TUNNEL_MTU);
    let (mut client_link, remote_link) = test_packet_link();
    let client = with_userspace_tcp_stream(&mut client_link, CLIENT_IP, SERVER, |mut stream| async move {
        stream.write_all(&[0x5a; 3000]).await.unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        buf
    });
    let remote = async {
        let mut remote = RawRemote::accept(remote_link).await;
        let mut received_bytes = 0;
        let mut saw_full_mtu = false;
        while received_bytes < 3000 {
            let packet = remote.link.recv_ip_packet().await.unwrap();
            assert!(packet.len() <= mtu);
            saw_full_mtu |= packet.len() == mtu;
            let Ipv4TcpPacket { source: _, destination: _, tcp } = ipv4_tcp_packet(&packet).unwrap();
            received_bytes += tcp.payload().len();
        }
        assert_eq!(received_bytes, 3000);
        assert!(saw_full_mtu);

        remote.send_tcp(remote.client.port().wrapping_add(1), 0, false, b"wrong-port");

        let mut udp = Vec::new();
        PacketBuilder::ipv4(SERVER.ip().octets(), CLIENT_IP.octets(), 64)
            .udp(SERVER.port(), remote.client.port())
            .write(&mut udp, b"ignored")
            .unwrap();
        remote.link.send_ip_packet(&udp);

        remote.send_tcp(remote.client.port(), 0, false, b"ok");
        remote
    };
    let (received, mut remote) = tokio::join!(client, remote);
    assert_eq!(received.unwrap(), *b"ok");

    let mut saw_rst = false;
    while let Ok(packet) = remote.link.receiver.try_recv() {
        let Ipv4TcpPacket { source, destination, tcp } = ipv4_tcp_packet(&packet).expect("unexpected non-TCP reply");
        assert_eq!((source, destination), (remote.client, SERVER));
        saw_rst |= tcp.rst();
    }
    assert!(saw_rst);
}

#[tokio::test]
async fn mid_stream_reset_wakes_blocked_writer() {
    let (mut client_link, remote_link) = test_packet_link();
    let client = with_userspace_tcp_stream(&mut client_link, CLIENT_IP, SERVER, |mut stream| async move {
        stream.write_all(&vec![0xaa; 3 * TCP_BUFFER_LEN]).await
    });
    let remote = async {
        let mut remote = RawRemote::accept(remote_link).await;
        remote.link.recv_ip_packet().await.unwrap();
        remote.send_tcp(remote.client.port(), 0, false, &[0xbb; 64]);
        remote.send_tcp(remote.client.port(), 64, true, &[]);
        remote
    };
    let (write_result, _remote) = tokio::join!(client, remote);
    assert_eq!(write_result.unwrap().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}
