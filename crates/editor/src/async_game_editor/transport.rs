//! Bounded framing for the opt-in loopback prototype. Never used by Project.
use serde_json::Value;
use std::io::Write;

pub(super) const MAX_HEADER: usize = 256 * 1024;
pub(super) const WIDTH: usize = 160;
pub(super) const HEIGHT: usize = 90;
pub(super) const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;

pub(super) fn write_header(writer: &mut impl Write, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    if bytes.len() + 1 > 1024 {
        return Err("Outgoing header exceeds limit".into());
    }
    writer.write_all(&bytes).map_err(|e| e.to_string())?;
    writer.write_all(b"\n").map_err(|e| e.to_string())?;
    writer.flush().map_err(|e| e.to_string())
}

#[derive(Default)]
pub(super) struct Decoder {
    bytes: Vec<u8>,
    pending: Option<(Value, usize)>,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.bytes.len() + bytes.len() > MAX_HEADER + FRAME_BYTES + 8192 {
            return Err("Receive buffer limit exceeded".into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    pub fn next_packet(&mut self) -> Result<Option<(Value, Vec<u8>)>, String> {
        if self.pending.is_none() {
            let Some(end) = self.bytes.iter().position(|&b| b == b'\n') else {
                if self.bytes.len() >= MAX_HEADER {
                    return Err("Header limit exceeded".into());
                }
                return Ok(None);
            };
            if end + 1 > MAX_HEADER {
                return Err("Header limit exceeded".into());
            }
            let value: Value =
                serde_json::from_slice(&self.bytes[..end]).map_err(|e| e.to_string())?;
            self.bytes.drain(..=end);
            let count = if value["op"] == "state" {
                let count = value["frame_len"].as_u64().ok_or("Missing frame_len")?;
                if count != 0 && count != FRAME_BYTES as u64 {
                    return Err("Unexpected frame_len".into());
                }
                count as usize
            } else {
                0
            };
            self.pending = Some((value, count));
        }
        let count = self.pending.as_ref().unwrap().1;
        if self.bytes.len() < count {
            return Ok(None);
        }
        let frame = self.bytes.drain(..count).collect();
        let (value, _) = self.pending.take().unwrap();
        Ok(Some((value, frame)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_header_and_frame_use_one_buffer() {
        let mut packet = b"{\"op\":\"state\",\"frame_len\":57600}\n".to_vec();
        packet.extend(vec![37; FRAME_BYTES]);
        let mut decoder = Decoder::default();
        for piece in packet.chunks(719) {
            decoder.feed(piece).unwrap();
        }
        let (header, frame) = decoder.next_packet().unwrap().unwrap();
        assert_eq!(header["op"], "state");
        assert_eq!(frame, vec![37; FRAME_BYTES]);
    }

    #[test]
    fn malformed_oversized_and_truncated_packets_refuse() {
        let mut malformed = Decoder::default();
        malformed.feed(b"{broken}\n").unwrap();
        assert!(malformed.next_packet().is_err());
        let mut oversized = Decoder::default();
        assert!(oversized.feed(&vec![b'x'; MAX_HEADER * 4]).is_err());
        let mut wrong = Decoder::default();
        wrong
            .feed(b"{\"op\":\"state\",\"frame_len\":18446744073709551615}\n")
            .unwrap();
        assert!(wrong.next_packet().is_err());
        let mut partial = Decoder::default();
        partial
            .feed(b"{\"op\":\"state\",\"frame_len\":57600}\nabc")
            .unwrap();
        assert!(partial.next_packet().unwrap().is_none());
    }
}
