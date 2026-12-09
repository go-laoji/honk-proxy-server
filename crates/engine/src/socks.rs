use crate::{
    BoxIo, ProxyError, dial::LeaseRetry, runtime::Session, target::Target, traffic::relay,
};
use sha2::{Digest, Sha256};
use std::net::{Ipv4Addr, Ipv6Addr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(crate) async fn serve(mut io: BoxIo, session: Session) -> Result<(), ProxyError> {
    let (request, worker) =
        match tokio::time::timeout(session.handshake_timeout(), handshake(&mut io, &session)).await
        {
            Ok(result) => result?,
            Err(_) => return Err(ProxyError::Timeout),
        };
    let target = match request {
        Request::Connect(target) => target,
        Request::Udp { address, port } => {
            return super::socks_udp::serve(io, session, address, port).await;
        }
    };
    let mut retry = LeaseRetry::for_worker(worker);
    let context = session
        .dialer
        .routing_context(&target, &session.selection_context);
    let upstream = match session
        .dialer
        .connect_with_retry(&target, false, &context, &mut retry)
        .await
    {
        Ok(connected) => connected,
        Err(error) => {
            reply(
                &mut io,
                match error {
                    ProxyError::Rejected => 2,
                    ProxyError::NoUpstream => 3,
                    ProxyError::Timeout => 6,
                    _ => 5,
                },
            )
            .await?;
            return Err(error);
        }
    };
    if let Some(observation) = upstream.observation.as_ref() {
        observation.bind_inbound_cancel(session.cancel.clone());
    }
    let tunnel = async {
        reply(&mut io, 0).await?;
        relay(io, upstream.io, session.limits.buffer_bytes, session.budget).await?;
        Ok(())
    };
    if let Some((deadline, cancel)) = retry.worker_lifetime() {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(ProxyError::Disconnected),
            _ = tokio::time::sleep_until(deadline.into()) => Err(ProxyError::Timeout),
            result = tunnel => result,
        }
    } else {
        tunnel.await
    }
}
async fn reply(io: &mut BoxIo, code: u8) -> Result<(), ProxyError> {
    io.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    io.flush().await?;
    Ok(())
}
enum Request {
    Connect(Target),
    Udp {
        address: std::net::IpAddr,
        port: u16,
    },
}
async fn handshake(
    io: &mut BoxIo,
    session: &Session,
) -> Result<(Request, Option<[u8; 32]>), ProxyError> {
    let requires_auth = session.requires_auth();
    let worker_affinity = session.worker_affinity();
    if io.read_u8().await? != 5 {
        return Err(ProxyError::InvalidTarget);
    }
    let count = io.read_u8().await?;
    let mut methods = vec![0; count as usize];
    io.read_exact(&mut methods).await?;
    let method = if requires_auth || worker_affinity {
        2
    } else {
        0
    };
    if !methods.contains(&method) {
        io.write_all(&[5, 255]).await?;
        io.flush().await?;
        return Err(ProxyError::InvalidTarget);
    }
    io.write_all(&[5, method]).await?;
    io.flush().await?;
    let worker = if requires_auth {
        authenticate_socks5(io, session).await?;
        None
    } else if worker_affinity {
        Some(worker_label(io).await?)
    } else {
        None
    };
    let mut prefix = [0; 4];
    io.read_exact(&mut prefix).await?;
    if prefix[0] != 5 || prefix[2] != 0 {
        reply(io, 1).await?;
        return Err(ProxyError::InvalidTarget);
    }
    if prefix[1] != 1 && (worker_affinity || prefix[1] != 3) {
        reply(io, 7).await?;
        return Err(ProxyError::InvalidTarget);
    }
    let host = match prefix[3] {
        1 => {
            let mut bytes = [0; 4];
            io.read_exact(&mut bytes).await?;
            Ipv4Addr::from(bytes).to_string()
        }
        4 => {
            let mut bytes = [0; 16];
            io.read_exact(&mut bytes).await?;
            Ipv6Addr::from(bytes).to_string()
        }
        3 => {
            let len = io.read_u8().await?;
            let mut bytes = vec![0; len as usize];
            io.read_exact(&mut bytes).await?;
            String::from_utf8(bytes).map_err(|_| ProxyError::InvalidTarget)?
        }
        _ => {
            reply(io, 8).await?;
            return Err(ProxyError::InvalidTarget);
        }
    };
    let port = io.read_u16().await?;
    if prefix[1] == 3 {
        return match host.parse() {
            Ok(address) => Ok((Request::Udp { address, port }, None)),
            Err(_) => {
                reply(io, 8).await?;
                Err(ProxyError::InvalidTarget)
            }
        };
    }
    match Target::new(&host, port) {
        Ok(target) => Ok((Request::Connect(target), worker)),
        Err(error) => {
            reply(io, 8).await?;
            Err(error)
        }
    }
}

async fn authenticate_socks5(io: &mut BoxIo, session: &Session) -> Result<(), ProxyError> {
    let version = io.read_u8().await?;
    let user_len = io.read_u8().await? as usize;
    if version != 1 || user_len == 0 {
        io.write_all(&[1, 1]).await?;
        io.flush().await?;
        return Err(ProxyError::Protocol);
    }
    let mut user_buf = [0u8; 255];
    io.read_exact(&mut user_buf[..user_len]).await?;
    let pass_len = io.read_u8().await? as usize;
    if pass_len == 0 {
        io.write_all(&[1, 1]).await?;
        io.flush().await?;
        return Err(ProxyError::Protocol);
    }
    let mut pass_buf = [0u8; 255];
    io.read_exact(&mut pass_buf[..pass_len]).await?;
    let valid = match (
        std::str::from_utf8(&user_buf[..user_len]),
        std::str::from_utf8(&pass_buf[..pass_len]),
    ) {
        (Ok(username), Ok(password)) => session.verify_credentials(username, password),
        _ => false,
    };
    if !valid {
        io.write_all(&[1, 1]).await?;
        io.flush().await?;
        return Err(ProxyError::Protocol);
    }
    io.write_all(&[1, 0]).await?;
    io.flush().await?;
    Ok(())
}

// The RFC 1929 frame carries an opaque worker label. No password is verified.
async fn worker_label(io: &mut BoxIo) -> Result<[u8; 32], ProxyError> {
    let version = io.read_u8().await?;
    let label_len = io.read_u8().await? as usize;
    if version != 1 || label_len == 0 {
        io.write_all(&[1, 1]).await?;
        io.flush().await?;
        return Err(ProxyError::Protocol);
    }
    let mut label = [0; 255];
    io.read_exact(&mut label[..label_len]).await?;
    let hash = Sha256::digest(&label[..label_len]).into();
    let password_len = io.read_u8().await? as usize;
    if password_len == 0 {
        io.write_all(&[1, 1]).await?;
        io.flush().await?;
        return Err(ProxyError::Protocol);
    }
    io.read_exact(&mut label[..password_len]).await?;
    io.write_all(&[1, 0]).await?;
    io.flush().await?;
    Ok(hash)
}
