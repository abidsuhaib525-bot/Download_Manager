//! Wire protocol shared with driver/common/mydlm_ioctl.h.
//!
//! All IOCTLs use METHOD_BUFFERED. Layouts are packed to match the C structs:
//!   MYDLM_FLOW_EVENT  = 128 bytes
//!   MYDLM_STATS       = 32 bytes
//!   MYDLM_SUBSCRIBE   = 12 bytes

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::DriverError;

pub const DEVICE_PATH: &str = r"\\.\MyDlmSniff";
pub const DEVICE_PATH_TDI: &str = r"\\.\MyDlmTdiSniff";
pub const WIRE_VERSION: u32 = 1;
pub const FLOW_EVENT_SIZE: usize = 128;
pub const STATS_SIZE: usize = 32;
pub const SUBSCRIBE_SIZE: usize = 12;
pub const MAX_FIRST_BYTES: usize = 64;

const FILE_DEVICE_UNKNOWN: u32 = 0x22;
const METHOD_BUFFERED: u32 = 0;
const FILE_ANY_ACCESS: u32 = 0;

const fn ctl_code(device_type: u32, function: u32, method: u32, access: u32) -> u32 {
    (device_type << 16) | (access << 14) | (function << 2) | method
}

pub const IOCTL_MYDLM_REGISTER: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_MYDLM_UNREGISTER: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_MYDLM_READ_EVENT: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x802, METHOD_BUFFERED, FILE_ANY_ACCESS);
pub const IOCTL_MYDLM_GET_STATS: u32 = ctl_code(FILE_DEVICE_UNKNOWN, 0x803, METHOD_BUFFERED, FILE_ANY_ACCESS);

pub const PROTO_TCP: u32 = 6;
pub const PROTO_UDP: u32 = 17;

/// 0 = outbound, 1 = inbound, 2 = unknown (driver could not tell).
pub const DIR_OUTBOUND: u32 = 0;
pub const DIR_INBOUND: u32 = 1;
pub const DIR_UNKNOWN: u32 = 2;

pub const AF_INET: u8 = 2;
pub const AF_INET6: u8 = 23;

const OFF_SIZE: usize = 0;
const OFF_VERSION: usize = 4;
const OFF_PID: usize = 8;
const OFF_PROTOCOL: usize = 12;
const OFF_DIRECTION: usize = 16;
const OFF_LOCAL_ADDR: usize = 20;
const OFF_REMOTE_ADDR: usize = 36;
const OFF_LOCAL_PORT: usize = 52;
const OFF_REMOTE_PORT: usize = 54;
const OFF_FAMILY: usize = 56;
const OFF_FIRST_LEN: usize = 60;
const OFF_FIRST_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowDirection {
    Outbound,
    Inbound,
    Unknown,
}

impl FlowDirection {
    pub fn as_wire(self) -> u32 {
        match self {
            FlowDirection::Outbound => DIR_OUTBOUND,
            FlowDirection::Inbound => DIR_INBOUND,
            FlowDirection::Unknown => DIR_UNKNOWN,
        }
    }

    fn from_wire(v: u32) -> Result<Self, DriverError> {
        match v {
            DIR_OUTBOUND => Ok(FlowDirection::Outbound),
            DIR_INBOUND => Ok(FlowDirection::Inbound),
            DIR_UNKNOWN => Ok(FlowDirection::Unknown),
            other => Err(DriverError::Protocol(format!("bad direction {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowEvent {
    pub pid: u32,
    /// IP protocol number (6 TCP, 17 UDP, other values passed through).
    pub protocol: u32,
    pub direction: FlowDirection,
    pub local_addr: IpAddr,
    pub remote_addr: IpAddr,
    pub local_port: u16,
    pub remote_port: u16,
    /// Plaintext prefix captured by the driver, at most 64 bytes.
    pub first_bytes: Vec<u8>,
}

impl FlowEvent {
    pub fn protocol_name(&self) -> &'static str {
        match self.protocol {
            PROTO_TCP => "tcp",
            PROTO_UDP => "udp",
            _ => "other",
        }
    }

    fn addr_bytes(addr: IpAddr) -> ([u8; 16], u8) {
        let mut buf = [0u8; 16];
        match addr {
            IpAddr::V4(v4) => {
                buf[..4].copy_from_slice(&v4.octets());
                (buf, AF_INET)
            }
            IpAddr::V6(v6) => {
                buf.copy_from_slice(&v6.octets());
                (buf, AF_INET6)
            }
        }
    }

    fn parse_addr(buf: &[u8], family: u8) -> Result<IpAddr, DriverError> {
        match family {
            AF_INET => {
                let mut octets = [0u8; 4];
                octets.copy_from_slice(&buf[..4]);
                Ok(IpAddr::V4(Ipv4Addr::from(octets)))
            }
            AF_INET6 => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&buf[..16]);
                Ok(IpAddr::V6(Ipv6Addr::from(octets)))
            }
            other => Err(DriverError::Protocol(format!("bad address family {other}"))),
        }
    }

    /// Encode into the fixed 128-byte driver wire layout.
    pub fn to_wire(&self) -> Result<[u8; FLOW_EVENT_SIZE], DriverError> {
        if self.first_bytes.len() > MAX_FIRST_BYTES {
            return Err(DriverError::Protocol("first_bytes longer than 64".into()));
        }
        let (local, local_family) = Self::addr_bytes(self.local_addr);
        let (remote, remote_family) = Self::addr_bytes(self.remote_addr);
        if local_family != remote_family {
            return Err(DriverError::Protocol("mixed address families".into()));
        }
        let mut out = [0u8; FLOW_EVENT_SIZE];
        out[OFF_SIZE..OFF_SIZE + 4].copy_from_slice(&(FLOW_EVENT_SIZE as u32).to_le_bytes());
        out[OFF_VERSION..OFF_VERSION + 4].copy_from_slice(&WIRE_VERSION.to_le_bytes());
        out[OFF_PID..OFF_PID + 4].copy_from_slice(&self.pid.to_le_bytes());
        out[OFF_PROTOCOL..OFF_PROTOCOL + 4].copy_from_slice(&self.protocol.to_le_bytes());
        out[OFF_DIRECTION..OFF_DIRECTION + 4].copy_from_slice(&self.direction.as_wire().to_le_bytes());
        out[OFF_LOCAL_ADDR..OFF_LOCAL_ADDR + 16].copy_from_slice(&local);
        out[OFF_REMOTE_ADDR..OFF_REMOTE_ADDR + 16].copy_from_slice(&remote);
        out[OFF_LOCAL_PORT..OFF_LOCAL_PORT + 2].copy_from_slice(&self.local_port.to_le_bytes());
        out[OFF_REMOTE_PORT..OFF_REMOTE_PORT + 2].copy_from_slice(&self.remote_port.to_le_bytes());
        out[OFF_FAMILY] = local_family;
        out[OFF_FIRST_LEN..OFF_FIRST_LEN + 4].copy_from_slice(&(self.first_bytes.len() as u32).to_le_bytes());
        out[OFF_FIRST_BYTES..OFF_FIRST_BYTES + self.first_bytes.len()].copy_from_slice(&self.first_bytes);
        Ok(out)
    }

    /// Decode and validate a wire event. Fails closed on any inconsistency.
    pub fn from_wire(data: &[u8]) -> Result<Self, DriverError> {
        if data.len() != FLOW_EVENT_SIZE {
            return Err(DriverError::Protocol(format!(
                "flow event size {} != {FLOW_EVENT_SIZE}",
                data.len()
            )));
        }
        let u32_at = |off: usize| -> u32 {
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        };
        let size = u32_at(OFF_SIZE) as usize;
        if size != FLOW_EVENT_SIZE {
            return Err(DriverError::Protocol(format!("embedded size {size} != {FLOW_EVENT_SIZE}")));
        }
        let version = u32_at(OFF_VERSION);
        if version != WIRE_VERSION {
            return Err(DriverError::Protocol(format!("unsupported wire version {version}")));
        }
        let family = data[OFF_FAMILY];
        let local_addr = Self::parse_addr(&data[OFF_LOCAL_ADDR..OFF_LOCAL_ADDR + 16], family)?;
        let remote_addr = Self::parse_addr(&data[OFF_REMOTE_ADDR..OFF_REMOTE_ADDR + 16], family)?;
        let first_len = u32_at(OFF_FIRST_LEN) as usize;
        if first_len > MAX_FIRST_BYTES {
            return Err(DriverError::Protocol(format!("first bytes length {first_len} > 64")));
        }
        let local_port = u16::from_le_bytes([data[OFF_LOCAL_PORT], data[OFF_LOCAL_PORT + 1]]);
        let remote_port = u16::from_le_bytes([data[OFF_REMOTE_PORT], data[OFF_REMOTE_PORT + 1]]);
        Ok(FlowEvent {
            pid: u32_at(OFF_PID),
            protocol: u32_at(OFF_PROTOCOL),
            direction: FlowDirection::from_wire(u32_at(OFF_DIRECTION))?,
            local_addr,
            remote_addr,
            local_port,
            remote_port,
            first_bytes: data[OFF_FIRST_BYTES..OFF_FIRST_BYTES + first_len].to_vec(),
        })
    }
}

/// Input for IOCTL_MYDLM_REGISTER: 12 bytes, pid 0 = observe all processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscribeRequest {
    pub pid: u32,
}

impl SubscribeRequest {
    pub fn to_wire(&self) -> [u8; SUBSCRIBE_SIZE] {
        let mut out = [0u8; SUBSCRIBE_SIZE];
        out[0..4].copy_from_slice(&(SUBSCRIBE_SIZE as u32).to_le_bytes());
        out[4..8].copy_from_slice(&WIRE_VERSION.to_le_bytes());
        out[8..12].copy_from_slice(&self.pid.to_le_bytes());
        out
    }

    pub fn from_wire(data: &[u8]) -> Result<Self, DriverError> {
        if data.len() != SUBSCRIBE_SIZE {
            return Err(DriverError::Protocol("bad subscribe request size".into()));
        }
        let size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        if size != SUBSCRIBE_SIZE || version != WIRE_VERSION {
            return Err(DriverError::Protocol("bad subscribe request header".into()));
        }
        Ok(Self { pid: u32::from_le_bytes([data[8], data[9], data[10], data[11]]) })
    }
}

/// Output for IOCTL_MYDLM_GET_STATS: 32 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriverStats {
    pub events_captured: u64,
    pub events_dropped: u64,
    pub queue_depth: u32,
    pub queue_capacity: u32,
}

impl DriverStats {
    pub fn to_wire(&self) -> [u8; STATS_SIZE] {
        let mut out = [0u8; STATS_SIZE];
        out[0..4].copy_from_slice(&(STATS_SIZE as u32).to_le_bytes());
        out[4..8].copy_from_slice(&WIRE_VERSION.to_le_bytes());
        out[8..16].copy_from_slice(&self.events_captured.to_le_bytes());
        out[16..24].copy_from_slice(&self.events_dropped.to_le_bytes());
        out[24..28].copy_from_slice(&self.queue_depth.to_le_bytes());
        out[28..32].copy_from_slice(&self.queue_capacity.to_le_bytes());
        out
    }

    pub fn from_wire(data: &[u8]) -> Result<Self, DriverError> {
        if data.len() != STATS_SIZE {
            return Err(DriverError::Protocol("bad stats response size".into()));
        }
        let size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let version = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        if size != STATS_SIZE || version != WIRE_VERSION {
            return Err(DriverError::Protocol("bad stats response header".into()));
        }
        let u64_at = |off: usize| -> u64 {
            let mut b = [0u8; 8];
            b.copy_from_slice(&data[off..off + 8]);
            u64::from_le_bytes(b)
        };
        Ok(Self {
            events_captured: u64_at(8),
            events_dropped: u64_at(16),
            queue_depth: u32::from_le_bytes([data[24], data[25], data[26], data[27]]),
            queue_capacity: u32::from_le_bytes([data[28], data[29], data[30], data[31]]),
        })
    }
}
