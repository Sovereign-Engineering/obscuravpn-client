use crate::{
    int_helper::u16_into_usize,
    quicwg::{QuicWgConnPacketSender, TUNNEL_MTU},
    rate_limited_log,
    tokio::AbortOnDrop,
};
use bytes::Bytes;
use nix::{errno::Errno, unistd};
use std::{os::fd::OwnedFd, sync::Arc, time::Duration};
use tokio::io::unix::AsyncFd;

const TUN_WRITE_BUF_LEN: usize = 4096;
const TUN_MIN_LOG_SILENCE: Duration = Duration::from_secs(5);

struct TunInner {
    write_buf_tx: std::sync::mpsc::SyncSender<Bytes>,
    _read_loop_task: AbortOnDrop,
}

impl TunInner {
    fn new(fd: &Arc<OwnedFd>, tunnel: QuicWgConnPacketSender) -> Option<Self> {
        let fd_watcher = AsyncFd::new(fd.clone())
            .inspect_err(|error| {
                tracing::error!(message_id = "sPCZix4J", ?error, "failed to create fd watcher for tun reader: {error}");
            })
            .ok()?;
        let read_loop_task = tokio::spawn(async move {
            let mut buf = Box::new([0; u16_into_usize(TUNNEL_MTU)]);
            loop {
                match fd_watcher.readable().await {
                    Ok(mut guard) => match unistd::read(&fd_watcher, &mut buf[..]) {
                        Ok(n) => {
                            if n > 0 {
                                tunnel.send(std::iter::once(&buf[..n]))
                            }
                        }
                        Err(Errno::EAGAIN) => {
                            guard.clear_ready();
                        }
                        Err(error) => {
                            tracing::error!(message_id = "eagh6Noh", ?error, "failed to read from tun");
                            break;
                        }
                    },
                    Err(error) => {
                        tracing::error!(message_id = "r5N6izcO", ?error, "failed to wait for tun to become readable");
                        break;
                    }
                }
            }
        })
        .into();
        let (write_buf_tx, write_buf_rx) = std::sync::mpsc::sync_channel::<Bytes>(TUN_WRITE_BUF_LEN);
        let fd = fd.clone();
        std::thread::Builder::new()
            .name("tun-writer".to_string())
            .spawn(move || {
                for packet in write_buf_rx {
                    if packet.len() > usize::from(TUNNEL_MTU) {
                        rate_limited_log!(
                            TUN_MIN_LOG_SILENCE,
                            tracing::warn!(message_id = "Yc1WxQBY", packet_size = packet.len(), "packet larger than MTU")
                        );
                    }
                    if let Err(error) = unistd::write(&fd, &packet) {
                        rate_limited_log!(
                            TUN_MIN_LOG_SILENCE,
                            tracing::error!(message_id = "W0sOhigq", ?error, "writing packet to tun failed")
                        );
                    }
                }
            })
            .inspect_err(|error| {
                tracing::error!(message_id = "KvTlYYVI", ?error, "failed to create writer thread: {error}");
            })
            .ok()?;
        Some(Self { write_buf_tx, _read_loop_task: read_loop_task })
    }
}

pub struct Tun {
    _fd: Arc<OwnedFd>,
    inner: Option<TunInner>,
}

impl Tun {
    pub fn spawn(fd: OwnedFd, tunnel: QuicWgConnPacketSender) -> Result<Self, Self> {
        let fd = Arc::new(fd);
        let inner = TunInner::new(&fd, tunnel);
        let this = Self { _fd: fd, inner };
        match &this.inner {
            Some(_) => Ok(this),
            None => Err(this),
        }
    }

    pub fn write(&self, packet: Bytes) {
        let Some(inner) = &self.inner else {
            rate_limited_log!(TUN_MIN_LOG_SILENCE, tracing::warn!(message_id = "HmsFIbqM", "no writer thread"));
            return;
        };
        match inner.write_buf_tx.try_send(packet) {
            Ok(()) => (),
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                rate_limited_log!(TUN_MIN_LOG_SILENCE, tracing::warn!(message_id = "1LECPoVh", "receiver disconnected"))
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                rate_limited_log!(TUN_MIN_LOG_SILENCE, tracing::warn!(message_id = "jmcPeITe", "write buffer full"))
            }
        }
    }
}
