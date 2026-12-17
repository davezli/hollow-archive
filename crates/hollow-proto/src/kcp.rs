//! mihoyo-flavoured KCP: 28-byte segment header (stock KCP + 4-byte `token`),
//! little-endian. Passive reassembly of PUSH segments into messages.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const HEADER_SIZE: usize = 28;
pub const CMD_PUSH: u8 = 81;
pub const CMD_ACK: u8 = 82;
pub const CMD_WASK: u8 = 83;
pub const CMD_WINS: u8 = 84;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub conv: u32,
    pub token: u32,
    pub cmd: u8,
    pub frg: u8,
    pub wnd: u16,
    pub ts: u32,
    pub sn: u32,
    pub una: u32,
    pub len: u32,
}

impl Header {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_SIZE {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Some(Header {
            conv: u32_at(0),
            token: u32_at(4),
            cmd: b[8],
            frg: b[9],
            wnd: u16::from_le_bytes([b[10], b[11]]),
            ts: u32_at(12),
            sn: u32_at(16),
            una: u32_at(20),
            len: u32_at(24),
        })
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.conv.to_le_bytes());
        out.extend_from_slice(&self.token.to_le_bytes());
        out.push(self.cmd);
        out.push(self.frg);
        out.extend_from_slice(&self.wnd.to_le_bytes());
        out.extend_from_slice(&self.ts.to_le_bytes());
        out.extend_from_slice(&self.sn.to_le_bytes());
        out.extend_from_slice(&self.una.to_le_bytes());
        out.extend_from_slice(&self.len.to_le_bytes());
    }
}

#[derive(Debug, Clone)]
struct Segment {
    frg: u8,
    data: Vec<u8>,
}

/// One direction of a KCP conversation.
#[derive(Debug, Default)]
pub struct Stream {
    rcv_buf: BTreeMap<u32, Segment>,
    rcv_queue: VecDeque<Segment>,
    rcv_nxt: u32,
    rcv_nxt_known: bool,
    /// The first sequence number seen; the stream starts here.
    start_sn: u32,
    /// Segments from before `start_sn` already handed out (so copies are skipped).
    early: BTreeSet<u32>,
    /// Number of times the buffer overflowed and we skipped ahead (lost data).
    pub gaps: u32,
    /// Whole messages that arrived after a later one had started the stream
    /// (reordered by the network or the capture) and were handed out late.
    pub late: u32,
}

impl Stream {
    /// Upper bound on out-of-order segments kept before we assume loss and skip ahead.
    pub const MAX_RCV_BUF: usize = 1024;
    /// How far before the first sequence number seen a segment may be and
    /// still be handed out late.
    pub const LATE_WINDOW: u32 = 256;

    /// Feed one UDP datagram (one or more KCP segments). Returns complete messages.
    pub fn feed(&mut self, mut data: &[u8]) -> Vec<Vec<u8>> {
        let mut late = Vec::new();
        while let Some(h) = Header::parse(data) {
            let rest = &data[HEADER_SIZE..];
            let len = h.len as usize;
            if len > rest.len() {
                break; // truncated datagram: keep what we already queued
            }
            if h.cmd == CMD_PUSH && len > 0 {
                if !self.rcv_nxt_known {
                    self.rcv_nxt = h.sn;
                    self.start_sn = h.sn;
                    self.rcv_nxt_known = true;
                }
                // A one-segment message from just before the first segment we
                // saw: the stream started on a reordered packet. Hand it out
                // on its own rather than dropping it as old.
                let before_start = self.start_sn.wrapping_sub(h.sn);
                if h.frg == 0 && before_start > 0 && before_start <= Self::LATE_WINDOW && self.early.insert(h.sn) {
                    late.push(rest[..len].to_vec());
                    self.late += 1;
                }
                let diff = h.sn.wrapping_sub(self.rcv_nxt) as i32;
                if diff >= 0 && !self.rcv_buf.contains_key(&h.sn) {
                    self.rcv_buf.insert(
                        h.sn,
                        Segment {
                            frg: h.frg,
                            data: rest[..len].to_vec(),
                        },
                    );
                }
                self.promote();
                if self.rcv_buf.len() > Self::MAX_RCV_BUF {
                    // Passive observer: we cannot request a retransmit, so skip the hole.
                    self.rcv_nxt = *self.rcv_buf.keys().next().unwrap();
                    self.gaps += 1;
                    self.promote();
                }
            }
            data = &rest[len..];
        }
        late.extend(self.drain());
        late
    }

    /// Segments received past a missing one, waiting for it to arrive. A
    /// count that keeps growing means the capture lost a packet mid-message.
    pub fn pending(&self) -> usize {
        self.rcv_buf.len()
    }

    fn promote(&mut self) {
        while let Some(seg) = self.rcv_buf.remove(&self.rcv_nxt) {
            self.rcv_queue.push_back(seg);
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
        }
    }

    fn drain(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(head) = self.rcv_queue.front() {
            let count = usize::from(head.frg) + 1;
            if self.rcv_queue.len() < count {
                break;
            }
            let complete = (0..count).all(|i| usize::from(self.rcv_queue[i].frg) == count - 1 - i);
            if !complete {
                self.rcv_queue.pop_front();
                continue;
            }
            let mut msg = Vec::new();
            for seg in self.rcv_queue.drain(..count) {
                msg.extend_from_slice(&seg.data);
            }
            out.push(msg);
        }
        out
    }
}

/// One direction of the game's traffic, split by KCP conversation. A game
/// client can open a second connection (a reconnect, or a parallel link) with
/// its own sequence numbers; mixing it into one stream leaves every later
/// segment waiting on a sequence number that never comes.
#[derive(Debug, Default)]
pub struct Streams {
    /// Keyed by (conv, token) in the order first seen.
    by_conv: Vec<((u32, u32), Stream)>,
}

impl Streams {
    /// Upper bound on conversations tracked; the oldest is dropped past this.
    pub const MAX_CONVERSATIONS: usize = 8;

    /// Feed one UDP datagram. A datagram carries segments of one conversation,
    /// so it goes whole to the conversation of its first segment.
    pub fn feed(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let Some(h) = Header::parse(data) else {
            return Vec::new();
        };
        let key = (h.conv, h.token);
        let i = match self.by_conv.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                if self.by_conv.len() >= Self::MAX_CONVERSATIONS {
                    self.by_conv.remove(0);
                }
                self.by_conv.push((key, Stream::default()));
                self.by_conv.len() - 1
            }
        };
        self.by_conv[i].1.feed(data)
    }

    /// Conversations seen so far.
    pub fn conversations(&self) -> usize {
        self.by_conv.len()
    }

    pub fn gaps(&self) -> u32 {
        self.by_conv.iter().map(|(_, s)| s.gaps).sum()
    }

    pub fn late(&self) -> u32 {
        self.by_conv.iter().map(|(_, s)| s.late).sum()
    }

    pub fn pending(&self) -> usize {
        self.by_conv.iter().map(|(_, s)| s.pending()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(sn: u32, frg: u8, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        Header {
            conv: 1,
            token: 2,
            cmd: CMD_PUSH,
            frg,
            wnd: 32,
            ts: 0,
            sn,
            una: 0,
            len: data.len() as u32,
        }
        .write(&mut v);
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn header_roundtrip() {
        let h = Header {
            conv: 1,
            token: 0xdeadbeef,
            cmd: CMD_ACK,
            frg: 3,
            wnd: 7,
            ts: 9,
            sn: 11,
            una: 13,
            len: 0,
        };
        let mut v = Vec::new();
        h.write(&mut v);
        assert_eq!(v.len(), HEADER_SIZE);
        assert_eq!(Header::parse(&v), Some(h));
        assert_eq!(Header::parse(&v[..27]), None);
    }

    #[test]
    fn single_push() {
        let mut s = Stream::default();
        assert_eq!(s.feed(&seg(5, 0, b"hello")), vec![b"hello".to_vec()]);
    }

    #[test]
    fn fragments_in_order_same_datagram() {
        let mut s = Stream::default();
        let mut d = seg(0, 2, b"a");
        d.extend(seg(1, 1, b"b"));
        d.extend(seg(2, 0, b"c"));
        assert_eq!(s.feed(&d), vec![b"abc".to_vec()]);
    }

    #[test]
    fn fragments_out_of_order_across_datagrams() {
        let mut s = Stream::default();
        assert!(s.feed(&seg(10, 2, b"a")).is_empty());
        assert!(s.feed(&seg(12, 0, b"c")).is_empty());
        assert_eq!(s.feed(&seg(11, 1, b"b")), vec![b"abc".to_vec()]);
    }

    #[test]
    fn duplicates_and_control_segments_ignored() {
        let mut s = Stream::default();
        let mut ack = Vec::new();
        Header {
            conv: 1,
            token: 2,
            cmd: CMD_ACK,
            frg: 0,
            wnd: 32,
            ts: 0,
            sn: 99,
            una: 0,
            len: 0,
        }
        .write(&mut ack);
        assert!(s.feed(&ack).is_empty());
        assert_eq!(s.feed(&seg(0, 0, b"x")), vec![b"x".to_vec()]);
        assert!(s.feed(&seg(0, 0, b"x")).is_empty());
        assert!(s.feed(&seg(1, 0, b"")).is_empty());
    }

    #[test]
    fn truncated_datagram_keeps_earlier_segments() {
        let mut s = Stream::default();
        let mut d = seg(0, 0, b"ok");
        let mut bad = seg(1, 0, b"truncated");
        bad.truncate(bad.len() - 3);
        d.extend(bad);
        assert_eq!(s.feed(&d), vec![b"ok".to_vec()]);
    }

    fn seg_conv(conv: u32, sn: u32, frg: u8, data: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        Header {
            conv,
            token: 2,
            cmd: CMD_PUSH,
            frg,
            wnd: 32,
            ts: 0,
            sn,
            una: 0,
            len: data.len() as u32,
        }
        .write(&mut v);
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn second_conversation_does_not_stall_the_first() {
        let mut s = Streams::default();
        assert_eq!(s.feed(&seg_conv(7, 500, 0, b"a")), vec![b"a".to_vec()]);
        // A reconnect: new conv, sequence numbers start again from 0.
        assert_eq!(s.feed(&seg_conv(9, 0, 0, b"x")), vec![b"x".to_vec()]);
        assert_eq!(s.feed(&seg_conv(9, 1, 0, b"y")), vec![b"y".to_vec()]);
        assert_eq!(s.feed(&seg_conv(7, 501, 0, b"b")), vec![b"b".to_vec()]);
        assert_eq!(s.conversations(), 2);
        assert_eq!((s.pending(), s.gaps(), s.late()), (0, 0, 0));
    }

    #[test]
    fn interleaved_conversations_with_overlapping_numbers() {
        let mut s = Streams::default();
        let mut out = Vec::new();
        for sn in 100..110 {
            out.extend(s.feed(&seg_conv(1, sn, 0, &[sn as u8])));
            out.extend(s.feed(&seg_conv(2, sn + 3, 0, &[sn as u8 + 100])));
        }
        assert_eq!(out.len(), 20);
        assert_eq!(s.pending(), 0);
    }

    #[test]
    fn oldest_conversation_dropped_past_the_limit() {
        let mut s = Streams::default();
        for conv in 0..(Streams::MAX_CONVERSATIONS as u32 + 2) {
            s.feed(&seg_conv(conv, 0, 0, b"z"));
        }
        assert_eq!(s.conversations(), Streams::MAX_CONVERSATIONS);
    }

    #[test]
    fn pending_counts_segments_behind_a_gap() {
        let mut s = Stream::default();
        assert_eq!(s.feed(&seg(0, 0, b"a")).len(), 1);
        assert_eq!(s.pending(), 0);
        assert!(s.feed(&seg(2, 0, b"c")).is_empty());
        assert!(s.feed(&seg(3, 0, b"d")).is_empty());
        assert_eq!(s.pending(), 2);
        assert_eq!(s.feed(&seg(1, 0, b"b")).len(), 3);
        assert_eq!(s.pending(), 0);
    }

    #[test]
    fn loss_recovery_after_overflow() {
        let mut s = Stream::default();
        assert_eq!(s.feed(&seg(0, 0, b"first")), vec![b"first".to_vec()]);
        // sn 1 is lost; buffer MAX+1 later segments, the last one triggers the skip.
        let last = 2 + Stream::MAX_RCV_BUF as u32;
        for sn in 2..=last {
            let out = s.feed(&seg(sn, 0, b"z"));
            if sn < last {
                assert!(out.is_empty(), "sn {sn}");
            } else {
                assert_eq!(out.len(), Stream::MAX_RCV_BUF + 1);
            }
        }
        assert_eq!(s.gaps, 1);
    }

    #[test]
    fn message_from_before_the_first_segment_is_handed_out_late() {
        let mut s = Stream::default();
        // sn 1 overtakes sn 0, so the stream starts at 1.
        assert_eq!(s.feed(&seg(1, 0, b"second")), vec![b"second".to_vec()]);
        assert_eq!(s.feed(&seg(0, 0, b"first")), vec![b"first".to_vec()]);
        assert_eq!(s.late, 1);
        // a copy of it (another capture component, or a retransmit) is skipped
        assert!(s.feed(&seg(0, 0, b"first")).is_empty());
        // fragments from before the start can't be put together, so they're dropped
        assert!(s.feed(&seg(u32::MAX, 1, b"frag")).is_empty());
        assert_eq!(s.feed(&seg(2, 0, b"third")), vec![b"third".to_vec()]);
        assert_eq!(s.late, 1);
    }

    #[test]
    fn clipped_coalesced_copy_and_full_copies_merge() {
        // One capture component sees a coalesced unit clipped partway through
        // sn 2; another sees each datagram whole. Fed both, nothing is lost.
        let mut s = Stream::default();
        let mut unit = Vec::new();
        for sn in 0..4 {
            unit.extend(seg(sn, 0, &[sn as u8; 100]));
        }
        unit.truncate(2 * (HEADER_SIZE + 100) + 50);
        let got = s.feed(&unit);
        assert_eq!(got.len(), 2);
        assert!(s.feed(&seg(0, 0, &[0; 100])).is_empty());
        assert!(s.feed(&seg(1, 0, &[1; 100])).is_empty());
        assert_eq!(s.feed(&seg(2, 0, &[2; 100])), vec![vec![2u8; 100]]);
        assert_eq!(s.feed(&seg(3, 0, &[3; 100])), vec![vec![3u8; 100]]);
        assert_eq!((s.pending(), s.gaps, s.late), (0, 0, 0));
    }

    #[test]
    fn sn_wraparound() {
        let mut s = Stream::default();
        assert_eq!(s.feed(&seg(u32::MAX, 0, b"a")), vec![b"a".to_vec()]);
        assert_eq!(s.feed(&seg(0, 0, b"b")), vec![b"b".to_vec()]);
    }
}
