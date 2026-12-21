//! Local network file sharing. Firewall rules may need to allow discovery and TCP transfers.

use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use moonisle_core::lan_model::DiscoveryAnnouncement;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub const DISCOVERY_PORT: u16 = 53317;
pub const TRANSFER_PORT: u16 = 53318;
const PROTOCOL_VERSION: u32 = 1;
const CHUNK_SIZE: usize = 64 * 1024;
const DEVICE_TTL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanDevice {
    pub name: String,
    pub addr: SocketAddr,
    pub version: String,
}

#[derive(Debug)]
pub enum LanCommand {
    AcceptOffer(u64),
    RejectOffer(u64),
    SendFile { addr: SocketAddr, path: PathBuf },
}

#[derive(Debug)]
pub enum LanEvent {
    PeerList(Vec<LanDevice>),
    IncomingOffer { id: u64, sender: String, file_name: String, file_size: u64 },
    Progress { id: u64, transferred: u64, total: u64 },
    Completed { id: u64, path: Option<PathBuf> },
    Failed { id: u64 },
}

pub struct LanShare {
    pub commands: Sender<LanCommand>,
    pub events: Receiver<LanEvent>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TransferHeader { file_name: String, file_size: u64, sender: String }

/// Starts UDP discovery and a TCP receive service. Bind failures are quiet.
pub fn start(name: impl Into<String>) -> LanShare {
    let name = name.into();
    let (command_tx, command_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let discovery_name = name.clone();
    let discovery_events = event_tx.clone();
    let _ = thread::Builder::new().name("moonisle-lan-discovery".into()).spawn(move || discovery_loop(discovery_name, discovery_events));
    let _ = thread::Builder::new().name("moonisle-lan-receiver".into()).spawn(move || receiver_loop(name, command_rx, event_tx));
    LanShare { commands: command_tx, events: event_rx }
}

fn discovery_loop(name: String, events: Sender<LanEvent>) {
    let Ok(socket) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else { return; };
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
    let packet = DiscoveryAnnouncement { name: name.clone(), port: TRANSFER_PORT, version: PROTOCOL_VERSION.to_string() };
    let Ok(payload) = packet.encode() else { return; };
    let mut devices: HashMap<SocketAddr, (LanDevice, Instant)> = HashMap::new();
    let mut last_broadcast = Instant::now() - Duration::from_secs(1);
    let mut last_publish = Instant::now();
    let mut buf = [0u8; 4096];
    loop {
        let now = Instant::now();
        if now.duration_since(last_broadcast) >= Duration::from_secs(1) {
            // Broadcast is best effort; interfaces and firewall policy vary.
            let _ = socket.send_to(&payload, ("255.255.255.255", DISCOVERY_PORT));
            last_broadcast = now;
        }
        if let Ok((len, source)) = socket.recv_from(&mut buf) {
            if let Ok(remote) = DiscoveryAnnouncement::decode(&buf[..len]) {
                if remote.port > 0 && remote.name != name {
                    let addr = SocketAddr::new(source.ip(), remote.port);
                    devices.insert(addr, (LanDevice { name: remote.name, addr, version: remote.version }, Instant::now()));
                }
            }
        }
        let now = Instant::now();
        devices.retain(|_, (_, seen)| now.duration_since(*seen) < DEVICE_TTL);
        if now.duration_since(last_publish) >= Duration::from_millis(500) {
            let peers = devices.values().map(|(d, _)| d.clone()).collect();
            if events.send(LanEvent::PeerList(peers)).is_err() { return; }
            last_publish = now;
        }
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn receiver_loop(name: String, commands: Receiver<LanCommand>, events: Sender<LanEvent>) {
    let pending: std::sync::Arc<std::sync::Mutex<HashMap<u64, Sender<bool>>>> = Default::default();
    let pending_commands = pending.clone();
    let command_events = events.clone();
    let _ = thread::Builder::new().name("moonisle-lan-commands".into()).spawn(move || {
        while let Ok(command) = commands.recv() {
            match command {
                LanCommand::AcceptOffer(id) => answer_offer(&pending_commands, id, true),
                LanCommand::RejectOffer(id) => answer_offer(&pending_commands, id, false),
                LanCommand::SendFile { addr, path } => {
                    let tx = command_events.clone();
                    let sender_name = name.clone();
                    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                    let _ = thread::Builder::new().name("moonisle-lan-send".into()).spawn(move || {
                        let result = send_file(addr, &path, &sender_name, |sent, total| { let _ = tx.send(LanEvent::Progress { id, transferred: sent, total }); });
                        match result { Ok(()) => { let _ = tx.send(LanEvent::Completed { id, path: None }); }, Err(_) => { let _ = tx.send(LanEvent::Failed { id }); } }
                    });
                }
            }
        }
    });
    // First bind can trigger a firewall prompt; inbound TCP must be allowed on private networks.
    let Ok(listener) = TcpListener::bind(("0.0.0.0", TRANSFER_PORT)) else { return; };
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue; };
        let tx = events.clone();
        let pending = pending.clone();
        let _ = thread::Builder::new().name("moonisle-lan-transfer".into()).spawn(move || receive_one(stream, tx, pending));
    }
}

fn answer_offer(pending: &std::sync::Arc<std::sync::Mutex<HashMap<u64, Sender<bool>>>>, id: u64, accepted: bool) {
    if let Ok(mut map) = pending.lock() { if let Some(reply) = map.remove(&id) { let _ = reply.send(accepted); } }
}

fn receive_one(mut stream: TcpStream, events: Sender<LanEvent>, pending: std::sync::Arc<std::sync::Mutex<HashMap<u64, Sender<bool>>>>) {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    if reader.by_ref().take(16 * 1024 + 1).read_until(b'\n', &mut line).is_err() || line.len() > 16 * 1024 { let _ = events.send(LanEvent::Failed { id }); return; }
    let Ok(header) = serde_json::from_slice::<TransferHeader>(&line) else { let _ = events.send(LanEvent::Failed { id }); return; };
    let (reply_tx, reply_rx) = bounded(1);
    if let Ok(mut map) = pending.lock() { map.insert(id, reply_tx); } else { return; }
    if events.send(LanEvent::IncomingOffer { id, sender: header.sender, file_name: safe_file_name(&header.file_name), file_size: header.file_size }).is_err() { return; }
    let accepted = reply_rx.recv_timeout(Duration::from_secs(120)).unwrap_or(false);
    if let Ok(mut map) = pending.lock() { map.remove(&id); }
    let mut stream = reader.into_inner();
    if stream.write_all(&[u8::from(accepted)]).is_err() || !accepted { let _ = events.send(LanEvent::Failed { id }); return; }
    let Some(dir) = dirs::download_dir().map(|p| p.join("MoonIsle")) else { let _ = events.send(LanEvent::Failed { id }); return; };
    if fs::create_dir_all(&dir).is_err() { let _ = events.send(LanEvent::Failed { id }); return; }
    let path = unique_path(&dir, &safe_file_name(&header.file_name));
    let Ok(mut file) = File::create(&path) else { let _ = events.send(LanEvent::Failed { id }); return; };
    let mut remaining = header.file_size;
    let mut transferred = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];
    while remaining > 0 {
        let wanted = remaining.min(buf.len() as u64) as usize;
        let Ok(count) = stream.read(&mut buf[..wanted]) else { let _ = fs::remove_file(&path); let _ = events.send(LanEvent::Failed { id }); return; };
        if count == 0 || file.write_all(&buf[..count]).is_err() { let _ = fs::remove_file(&path); let _ = events.send(LanEvent::Failed { id }); return; }
        remaining -= count as u64;
        transferred += count as u64;
        let _ = events.send(LanEvent::Progress { id, transferred, total: header.file_size });
    }
    if file.flush().is_err() { let _ = fs::remove_file(&path); let _ = events.send(LanEvent::Failed { id }); return; }
    let _ = events.send(LanEvent::Completed { id, path: Some(path) });
}

fn safe_file_name(name: &str) -> String {
    let leaf = Path::new(name).file_name().and_then(|s| s.to_str()).unwrap_or("received-file");
    let cleaned: String = leaf.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(180).collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." { "received-file".into() } else { cleaned }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() { return first; }
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("received-file");
    let ext = p.extension().and_then(|s| s.to_str());
    for suffix in 1u32.. {
        let candidate = match ext { Some(ext) => dir.join(format!("{stem} ({suffix}).{ext}")), None => dir.join(format!("{stem} ({suffix})")) };
        if !candidate.exists() { return candidate; }
    }
    first
}

/// Sends a file and invokes progress with bytes sent and total bytes.
pub fn send_file<F>(addr: SocketAddr, path: impl AsRef<Path>, sender: &str, mut progress: F) -> io::Result<()>
where F: FnMut(u64, u64) {
    let path = path.as_ref();
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();
    let header = TransferHeader { file_name: path.file_name().and_then(|s| s.to_str()).unwrap_or("file").into(), file_size: total, sender: sender.into() };
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(120)))?;
    let header = serde_json::to_vec(&header).map_err(io::Error::other)?;
    stream.write_all(&header)?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut response = [0u8; 1];
    stream.read_exact(&mut response)?;
    if response[0] != 1 { return Err(io::Error::new(io::ErrorKind::PermissionDenied, "receiver rejected file")); }
    let mut sent = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 { break; }
        stream.write_all(&buf[..count])?;
        sent += count as u64;
        progress(sent, total);
    }
    Ok(())
}
