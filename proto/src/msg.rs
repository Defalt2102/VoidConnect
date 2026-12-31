use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Clipboard text and cursor pictures are the biggest messages.
pub const MAX_MSG: usize = 8 * 1024 * 1024;
pub const MAX_CLIPBOARD: usize = 4 * 1024 * 1024;

/// The first message on every stream the client opens.
#[derive(Serialize, Deserialize, Debug)]
pub enum Open {
    Control { name: String, version: String },
    /// One proof for every way to read what was typed, as only the receiver knows which kind of password it is.
    Pair { name: String, proofs: Vec<[u8; 32]> },
    List { path: String },
    Download { path: String },
    /// `size` bytes follow. The receiver never replaces a file, it picks a free name.
    Upload { dir: String, name: String, size: u64 },
    /// Asks for the newest version. It restarts by itself afterwards.
    Update,
    /// Sizes the display can have.
    Modes { display: u32 },
    Resize { display: u32, w: u32, h: u32 },
    /// Stays open. The receiver says here what else than text was copied over there.
    Clips,
    /// Asks for what was offered as `n`.
    ClipGet { n: u64 },
    /// The picture or the files follow, one after the other.
    ClipPut(Clip),
}

/// Something in a clipboard that goes over a stream of its own.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Clip { Picture { size: u64 }, Files(Vec<ClipItem>) }
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClipItem {
    /// Below the folder it was copied from, with slashes.
    pub path: String,
    pub dir: bool,
    pub size: u64,
}
#[derive(Serialize, Deserialize, Debug)]
pub enum ClipSay {
    /// Comes first, so the client knows that this version can do it.
    Hello,
    Offer { n: u64, clip: Clip },
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Reply {
    Paired { proof: [u8; 32], info: HostInfo },
    Listing { path: String, parent: Option<String>, entries: Vec<Entry> },
    /// `size` bytes follow.
    File { size: u64 },
    Saved { path: String },
    Error(String),
    Updating { build: u64 },
    Current,
    Modes(Vec<(u32, u32)>),
    Done,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub dir: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HostInfo {
    pub host: String,
    pub os: String,
    pub version: String,
    pub macs: Vec<String>,
    /// False when it runs without the service: no sign-in screen, no Ctrl+Alt+Del.
    pub service: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Display {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub primary: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct VideoWish {
    pub display: u32,
    pub max_w: u32,
    pub max_h: u32,
    pub fps: u32,
    pub kbps: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum Input {
    /// 0..=65535 across the display that is being streamed.
    Move { x: u16, y: u16 },
    /// 0 left, 1 middle, 2 right, 3 back, 4 forward.
    Button { button: u8, down: bool },
    Wheel { x: i32, y: i32 },
    /// Scan code of set 1; `ext` for the keys with an E0 prefix.
    Key { scan: u16, ext: bool, down: bool },
    ReleaseAll,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ClientMsg {
    Video(Option<VideoWish>),
    KeyFrame,
    /// Sequence number of the newest frame that arrived.
    Ack(u32),
    Input(Vec<Input>),
    Clipboard(String),
    /// Typed key by key, for sign-in screens where pasting doesn't work.
    TypeText(String),
    CtrlAltDel,
    Lock,
    Restart,
    /// Wake a sleeping machine in the network of this receiver.
    Wake(String),
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ServerMsg {
    Welcome(HostInfo),
    Displays(Vec<Display>),
    Stats { cpu: f32, mem_used: u64, mem_total: u64, uptime: u64, user: Option<String> },
    Clipboard(String),
    Cursor { w: u16, h: u16, hot_x: u16, hot_y: u16, rgba: Vec<u8> },
    CursorHidden,
    Encoder(String),
    Notice(String),
}

/// Goes before every picture on the video stream.
#[derive(Debug, Clone, Copy)]
pub struct FrameHead {
    pub seq: u32,
    pub key: bool,
    pub w: u16,
    pub h: u16,
    pub len: u32,
}
impl FrameHead {
    pub const SIZE: usize = 13;
    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(&self.seq.to_le_bytes());
        b[4] = self.key as u8;
        b[5..7].copy_from_slice(&self.w.to_le_bytes());
        b[7..9].copy_from_slice(&self.h.to_le_bytes());
        b[9..13].copy_from_slice(&self.len.to_le_bytes());
        b
    }
    pub fn from_bytes(b: &[u8; Self::SIZE]) -> Self {
        Self {
            seq: u32::from_le_bytes(b[..4].try_into().unwrap()),
            key: b[4] != 0,
            w: u16::from_le_bytes(b[5..7].try_into().unwrap()),
            h: u16::from_le_bytes(b[7..9].try_into().unwrap()),
            len: u32::from_le_bytes(b[9..13].try_into().unwrap()),
        }
    }
}

pub async fn send<T: Serialize>(w: &mut (impl AsyncWrite + Unpin), m: &T) -> Result<()> {
    let body = postcard::to_stdvec(m)?;
    if body.len() > MAX_MSG { bail!("message too big") }
    let mut all = Vec::with_capacity(body.len() + 4);
    all.extend_from_slice(&(body.len() as u32).to_le_bytes());
    all.extend_from_slice(&body);
    w.write_all(&all).await?;
    Ok(())
}
pub async fn recv<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    recv_max(r, MAX_MSG).await
}
/// With a small limit for peers that haven't proven who they are.
pub async fn recv_max<T: DeserializeOwned>(r: &mut (impl AsyncRead + Unpin), max: usize) -> Result<T> {
    let n = r.read_u32_le().await? as usize;
    if n > max { bail!("message too big") }
    let mut b = vec![0; n];
    r.read_exact(&mut b).await?;
    Ok(postcard::from_bytes(&b)?)
}
