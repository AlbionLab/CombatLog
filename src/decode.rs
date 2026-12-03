use bumpalo::Bump;
use meter_core::CaptureFrame;
use meter_core::capture::network::{NetworkDecoder, is_game_port};
use meter_core::capture::photon::PhotonTransport;
use meter_core::capture::protocol18::{self, WireMessage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::In => "in",
            Direction::Out => "out",
        }
    }
}

#[derive(Default, Clone, Copy)]
pub struct Counters {
    pub frames: u64,
    pub datagrams: u64,
    pub messages: u64,
    pub encrypted: u64,
    pub undecoded: u64,
}

pub struct Decoder {
    network: NetworkDecoder,
    photon: PhotonTransport,
    arena: Bump,
    pub counters: Counters,
}

impl Decoder {
    pub fn new() -> Self {
        Self { network: NetworkDecoder::new(), photon: PhotonTransport::new(), arena: Bump::new(), counters: Counters::default() }
    }

    pub fn feed(&mut self, frame: &CaptureFrame, mut sink: impl FnMut(i64, Direction, &WireMessage)) {
        let Self { network, photon, arena, counters } = self;
        counters.frames += 1;
        let Some(datagram) = network.decode(frame).datagram else { return };
        let direction = if is_game_port(datagram.source_port) && !is_game_port(datagram.destination_port) {
            Direction::In
        } else if is_game_port(datagram.destination_port) && !is_game_port(datagram.source_port) {
            Direction::Out
        } else {
            return;
        };
        counters.datagrams += 1;
        photon.decode(&datagram);
        for message in photon.messages() {
            let payload = photon.payload(message);
            if payload.len() < 2 {
                continue;
            }
            counters.messages += 1;
            if payload[1] & 0x80 != 0 {
                counters.encrypted += 1;
                continue;
            }
            arena.reset();
            match protocol18::decode_in(payload, arena).message {
                Some(wire) => sink(message.timestamp_us, direction, &wire),
                None => counters.undecoded += 1,
            }
        }
    }
}
