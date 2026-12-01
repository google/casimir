// Copyright 2023, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Packet parsers and serializers.

/// Error returned when an NCI packet is shorter than its 3-byte common header.
#[derive(thiserror::Error, Clone, Copy, Debug, Eq, PartialEq)]
#[error("NCI packet shorter than 3-byte header")]
pub struct PacketTooShort;

/// Error returned by packet framing and serialization helpers.
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum Error {
    /// Underlying I/O error while reading or writing a packet stream.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Failed to decode an NCI packet header.
    #[error(transparent)]
    Decode(#[from] pdl_runtime::DecodeError),
    /// NCI packet was shorter than the 3-byte common header.
    #[error(transparent)]
    PacketTooShort(#[from] PacketTooShort),
}

/// NCI packet parser and serializer.
pub mod nci {
    #[allow(
        clippy::all,
        clippy::pedantic,
        clippy::indexing_slicing,
        clippy::unwrap_used,
        unused,
        missing_docs
    )]
    mod generated {
        include!(concat!(env!("OUT_DIR"), "/nci_packets.rs"));
    }

    pub use generated::*;

    use futures::stream::{self, Stream};
    use pdl_runtime::Packet;
    use std::pin::Pin;
    use tokio::io::{AsyncRead, AsyncWrite};

    const PBF_MASK: u8 = 0x10;

    impl ConnId {
        /// Create a Conn ID with `id` as an offset in the range of dynamic
        /// identifiers.
        pub fn from_dynamic(id: u8) -> Self {
            id.checked_add(2).and_then(|v| ConnId::try_from(v).ok()).expect("valid dynamic ConnId")
        }

        /// Return the index for a dynamic Conn ID.
        pub fn to_dynamic(id: Private<u8>) -> u8 {
            id.checked_sub(2).expect("valid dynamic ConnId")
        }
    }

    impl RfDiscoveryId {
        /// Create the default reserved RF Discovery ID.
        pub fn reserved() -> Self {
            RfDiscoveryId::try_from(0).expect("valid reserved RfDiscoveryId")
        }

        /// Create an RF Discovery ID with `id` as an offset in the range of
        /// non-reserved identifiers.
        pub fn from_index(id: usize) -> Self {
            u8::try_from(id)
                .ok()
                .and_then(|v| v.checked_add(1))
                .and_then(|v| RfDiscoveryId::try_from(v).ok())
                .filter(|v| matches!(v, RfDiscoveryId::Id(_)))
                .expect("valid RfDiscoveryId")
        }

        /// Return the index for a valid RF Discovery ID.
        pub fn to_index(id: Private<u8>) -> usize {
            usize::from(id.checked_sub(1).expect("valid RfDiscoveryId"))
        }
    }

    impl NfceeId {
        /// Create an `Nfcee` variant (`0x10..=0x7f`).
        pub fn nfcee(id: u8) -> Self {
            NfceeId::try_from(id)
                .ok()
                .filter(|v| matches!(v, NfceeId::Nfcee(_)))
                .expect("valid NfceeId")
        }

        /// Create an `HciNfcee` variant (`0x80..=0xfe`).
        pub fn hci_nfcee(id: u8) -> Self {
            NfceeId::try_from(id)
                .ok()
                .filter(|v| matches!(v, NfceeId::HciNfcee(_)))
                .expect("valid hci NfceeId")
        }
    }

    /// Read NCI Control and Data packet segments received on the NCI
    /// transport.
    pub struct Reader {
        socket: Pin<Box<dyn AsyncRead + Send>>,
    }

    /// Write NCI Control and Data packets received to the NCI transport.
    /// Performs segmentation of the packets.
    pub struct Writer {
        socket: Pin<Box<dyn AsyncWrite + Send>>,
    }

    impl Reader {
        /// Create an NCI reader from an NCI transport.
        pub fn new<T: AsyncRead + Send + 'static>(rx: T) -> Self {
            Reader { socket: Box::pin(rx) }
        }

        /// Read a single NCI packet segment (header and payload) from the
        /// reader. Segmented packets are not re-assembled: the receiver needs
        /// to see each segment of a Data Message to grant credits to the
        /// sender, which waits for them before sending the next segment.
        pub async fn read(&mut self) -> Result<Vec<u8>, super::Error> {
            use tokio::io::AsyncReadExt;

            const HEADER_SIZE: usize = 3;
            let mut header_bytes = [0; HEADER_SIZE];

            // Read the common packet header.
            self.socket.read_exact(&mut header_bytes).await?;
            let header = PacketHeader::decode_full(&header_bytes)?;

            // Read the packet payload.
            let payload_length = usize::from(header.payload_length());
            let mut payload_bytes = vec![0; payload_length];
            self.socket.read_exact(&mut payload_bytes).await?;

            Ok([header_bytes.as_slice(), &payload_bytes].concat())
        }

        /// Convert this reader into a stream of NCI packet segments.
        pub fn into_stream(self) -> impl Stream<Item = Result<Vec<u8>, super::Error>> + Send {
            stream::try_unfold(self, |mut reader| async move {
                Ok(Some((reader.read().await?, reader)))
            })
        }
    }

    /// A mutable reference to the stream returned by `into_stream`.
    pub type StreamRefMut<'a> =
        Pin<&'a mut (dyn Stream<Item = Result<Vec<u8>, super::Error>> + Send)>;

    impl Writer {
        /// Create an NCI writer from an NCI transport.
        pub fn new<T: AsyncWrite + Send + 'static>(rx: T) -> Self {
            Writer { socket: Box::pin(rx) }
        }

        /// Write a single NCI packet to the writer. The packet is automatically
        /// segmented if the payload exceeds the maximum size limit.
        pub async fn write(&mut self, packet: &[u8]) -> Result<(), super::Error> {
            use tokio::io::AsyncWriteExt;

            let Some((&[mt_gid, byte1, _], mut packet)) = packet.split_first_chunk::<3>() else {
                return Err(super::PacketTooShort.into());
            };

            loop {
                // Update header with framing information.
                let chunk_length = u8::try_from(packet.len()).unwrap_or(u8::MAX);
                let pbf = if usize::from(chunk_length) < packet.len() {
                    PacketBoundaryFlag::Incomplete
                } else {
                    PacketBoundaryFlag::CompleteOrFinal
                };
                let header_bytes = [(mt_gid & !PBF_MASK) | ((pbf as u8) << 4), byte1, chunk_length];

                let (chunk, rest) = packet.split_at(usize::from(chunk_length));

                // Write the header and payload segment bytes.
                self.socket.write_all(&header_bytes).await?;
                self.socket.write_all(chunk).await?;
                packet = rest;

                if packet.is_empty() {
                    return Ok(());
                }
            }
        }
    }
}

/// RF packet parser and serializer.
pub mod rf {
    #![allow(clippy::all)]
    #![allow(clippy::pedantic)]
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]
    #![allow(unused)]
    #![allow(missing_docs)]

    include!(concat!(env!("OUT_DIR"), "/rf_packets.rs"));
}

impl From<rf::Protocol> for nci::RfProtocolType {
    fn from(protocol: rf::Protocol) -> Self {
        match protocol {
            rf::Protocol::Undetermined => nci::RfProtocolType::Undetermined,
            rf::Protocol::T1t => nci::RfProtocolType::T1t,
            rf::Protocol::T2t => nci::RfProtocolType::T2t,
            rf::Protocol::T3t => nci::RfProtocolType::T3t,
            rf::Protocol::IsoDep => nci::RfProtocolType::IsoDep,
            rf::Protocol::NfcDep => nci::RfProtocolType::NfcDep,
            rf::Protocol::T5t => nci::RfProtocolType::T5t,
            rf::Protocol::Ndef => nci::RfProtocolType::Ndef,
        }
    }
}

impl From<nci::RfProtocolType> for rf::Protocol {
    fn from(protocol: nci::RfProtocolType) -> Self {
        match protocol {
            nci::RfProtocolType::Undetermined => rf::Protocol::Undetermined,
            nci::RfProtocolType::T1t => rf::Protocol::T1t,
            nci::RfProtocolType::T2t => rf::Protocol::T2t,
            nci::RfProtocolType::T3t => rf::Protocol::T3t,
            nci::RfProtocolType::IsoDep => rf::Protocol::IsoDep,
            nci::RfProtocolType::NfcDep => rf::Protocol::NfcDep,
            nci::RfProtocolType::T5t => rf::Protocol::T5t,
            nci::RfProtocolType::Ndef => rf::Protocol::Ndef,
        }
    }
}

impl TryFrom<nci::RfTechnologyAndMode> for rf::Technology {
    type Error = nci::RfTechnologyAndMode;
    fn try_from(protocol: nci::RfTechnologyAndMode) -> Result<Self, Self::Error> {
        Ok(match protocol {
            nci::RfTechnologyAndMode::NfcAPassivePollMode
            | nci::RfTechnologyAndMode::NfcAPassiveListenMode => rf::Technology::NfcA,
            nci::RfTechnologyAndMode::NfcBPassivePollMode
            | nci::RfTechnologyAndMode::NfcBPassiveListenMode => rf::Technology::NfcB,
            nci::RfTechnologyAndMode::NfcFPassivePollMode
            | nci::RfTechnologyAndMode::NfcFPassiveListenMode => rf::Technology::NfcF,
            nci::RfTechnologyAndMode::NfcVPassivePollMode => rf::Technology::NfcV,
            _ => return Err(protocol),
        })
    }
}

impl rf::Technology {
    /// Creates an rf::Technology from a byte.
    pub fn from_u8(value: u8) -> Self {
        match value {
            0 => rf::Technology::NfcA,
            1 => rf::Technology::NfcB,
            2 => rf::Technology::NfcF,
            3 => rf::Technology::NfcV,
            _ => rf::Technology::Raw,
        }
    }
}

impl From<rf::DeactivateType> for nci::DeactivationType {
    fn from(type_: rf::DeactivateType) -> Self {
        match type_ {
            rf::DeactivateType::IdleMode => nci::DeactivationType::IdleMode,
            rf::DeactivateType::SleepMode => nci::DeactivationType::SleepMode,
            rf::DeactivateType::SleepAfMode => nci::DeactivationType::SleepAfMode,
            rf::DeactivateType::Discovery => nci::DeactivationType::Discovery,
        }
    }
}

impl From<nci::DeactivationType> for rf::DeactivateType {
    fn from(type_: nci::DeactivationType) -> Self {
        match type_ {
            nci::DeactivationType::IdleMode => rf::DeactivateType::IdleMode,
            nci::DeactivationType::SleepMode => rf::DeactivateType::SleepMode,
            nci::DeactivationType::SleepAfMode => rf::DeactivateType::SleepAfMode,
            nci::DeactivationType::Discovery => rf::DeactivateType::Discovery,
        }
    }
}

impl From<rf::DeactivateReason> for nci::DeactivationReason {
    fn from(reason: rf::DeactivateReason) -> Self {
        match reason {
            rf::DeactivateReason::DhRequest => nci::DeactivationReason::DhRequest,
            rf::DeactivateReason::EndpointRequest => nci::DeactivationReason::EndpointRequest,
            rf::DeactivateReason::RfLinkLoss => nci::DeactivationReason::RfLinkLoss,
            rf::DeactivateReason::NfcBBadAfi => nci::DeactivationReason::NfcBBadAfi,
            rf::DeactivateReason::DhRequestFailed => nci::DeactivationReason::DhRequestFailed,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::nci;

    #[tokio::test]
    async fn test_nci_reader_reads_writer_segments() {
        let (client, server) = tokio::io::duplex(4096);
        let mut writer = nci::Writer::new(client);
        let mut reader = nci::Reader::new(server);

        let mut packet = vec![0x20, 0x02, 0x00];
        packet.extend(0u8..=255);
        packet.extend([0xaa, 0xbb, 0xcc, 0xdd]);

        writer.write(&packet).await.unwrap();
        let seg1 = reader.read().await.unwrap();
        let seg2 = reader.read().await.unwrap();

        assert_eq!(seg1, [&[0x30, 0x02, 255], &packet[3..258]].concat());
        assert_eq!(seg2, [&[0x20, 0x02, 5], &packet[258..]].concat());
    }
}
