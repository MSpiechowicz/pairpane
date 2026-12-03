//! Making the endpoint: relays off, no address lookup but mDNS (added later), the ports of the configuration in order.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use iroh::endpoint::{BindOpts, QuicTransportConfig, VarInt, presets};
use iroh::{Endpoint, SecretKey};

use super::discovery::{self, Discovery};
use super::{LINK_ALPN, LinkConfig};
use crate::clip::CLIP_ALPN;
use crate::error::{Error, Result};
use crate::files::FILES_ALPN;
use crate::pairing::PAIR_ALPN;

/// Makes the endpoint on the first port of the configuration that can be bound. Relays are off (the endpoint is built
/// from the empty relay setting) and no address lookup is added here, so it never contacts a server. A port that cannot
/// be bound is logged and the next one is tried.
pub async fn bind(config: &LinkConfig, key: SecretKey, name: &str) -> Result<Endpoint> {
    let mut last_error = Error::Bind("no port to try".to_owned());

    for (index, port) in config.ports.iter().enumerate() {
        match bind_on(config, key.clone(), name, *port).await {
            Ok(endpoint) => return Ok(endpoint),
            Err(error) => {
                let next = config.ports.get(index + 1);
                tracing::warn!(port, %error, ?next, "the port could not be bound");
                last_error = error;
            }
        }
    }

    Err(last_error)
}

/// How many bytes the other device may send on one stream before this one has read some of them. A file is one stream,
/// so this is what is in flight on a transfer: it holds the speed to the window over the round trip, 800 MB/s at 10 ms.
const STREAM_WINDOW: u32 = 8 * 1024 * 1024;

/// How many bytes the other device may send on all the streams of a connection together: three streams at full speed.
/// Two readers that stop reading each hold a stream window, and what is left is for the requests beside them (a listing
/// is answered on the same connection). The default of iroh puts no limit here, so a connection could be made to hold a
/// window for each of its streams.
const CONNECTION_WINDOW: u32 = 3 * STREAM_WINDOW;

/// How many requests the other device may have open on a connection at once: four times what is answered at once (see
/// `MAX_IN_FLIGHT` of the files protocol), the rest wait in the transport of the one that opens them. The pairing and
/// the hello speak on one stream each.
const MAX_STREAMS: u32 = 32;

/// The settings of QUIC that differ from the ones of iroh, which are made for a link of 100 Mbit/s and 100 ms (a window
/// of 1.25 MB for a stream, and so 250 MB/s at 5 ms and 62 MB/s at 20 ms, whatever the network can carry). The windows
/// are what a connection may hold in memory, so they bound it: at most [`CONNECTION_WINDOW`] received and not yet read,
/// and as much sent and not yet heard of, which is 48 MiB for a connection (the buffers of a transfer and the bytes
/// that an upload keeps for a connection that is lost come on top, 8 MiB each at the most). The service has at most
/// [`MAX_CONNECTIONS`](super::MAX_CONNECTIONS) of them. None of the protocols uses a stream that only the other device
/// sends on, or a datagram, so the other device may open none and send none.
fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .receive_window(VarInt::from_u32(CONNECTION_WINDOW))
        .send_window(u64::from(CONNECTION_WINDOW))
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_receive_buffer_size(None)
        .build()
}

async fn bind_on(config: &LinkConfig, key: SecretKey, name: &str, port: u16) -> Result<Endpoint> {
    let failed = |error: &dyn std::fmt::Display| Error::Bind(error.to_string());

    let mut alpns = vec![PAIR_ALPN.to_vec(), LINK_ALPN.to_vec(), FILES_ALPN.to_vec()];
    if config.serves_clip() {
        alpns.push(CLIP_ALPN.to_vec());
    }

    let mut builder = Endpoint::builder(presets::Minimal)
        .transport_config(transport())
        .secret_key(key)
        .alpns(alpns)
        .clear_ip_transports();

    if config.loopback_only {
        builder = builder
            .bind_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .map_err(|e| failed(&e))?;
    } else {
        builder = builder
            .bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
            .map_err(|e| failed(&e))?
            // A machine without IPv6 (or one whose IPv4 socket already covers it) still works.
            .bind_addr_with_opts(
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)),
                BindOpts::default().set_is_required(false),
            )
            .map_err(|e| failed(&e))?;
    }

    // The name goes out with the announcement, which is made only while a code is active (or always, if asked for).
    if config.discovery != Discovery::Off
        && let Some(data) = discovery::announced_name(name)
    {
        builder = builder.user_data_for_address_lookup(data);
    }

    builder.bind().await.map_err(|e| failed(&e))
}
