// Copyright 2026, The Android Open Source Project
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

//! Async socket framing and event-loop bridge shared by the Casimir CLI binaries.

use casimir::{
    Casimir, Id, NciPacket,
    packets::{nci, rf},
};
use log::warn;
use pdl_runtime::Packet;
use std::{collections::HashMap, io, time::Instant};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
    task::AbortHandle,
};

#[derive(thiserror::Error, Debug)]
enum IoError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Decode(#[from] pdl_runtime::DecodeError),
    #[error(transparent)]
    Encode(#[from] pdl_runtime::EncodeError),
    #[error("RF packet length {actual} exceeds maximum {max}")]
    RfPacketTooLong { actual: usize, max: usize },
}

enum DeviceEventKind {
    NciSegment(NciPacket),
    RfPacket(Vec<u8>),
    Disconnected(IoError),
}

/// Incoming socket event forwarded from a device I/O task to the main loop.
pub struct DeviceEvent {
    id: Id,
    kind: DeviceEventKind,
}

enum DeviceSink {
    Nci(mpsc::UnboundedSender<NciPacket>),
    Rf(mpsc::UnboundedSender<rf::RfPacket>),
}

struct DeviceConnection {
    sink: DeviceSink,
    reader: AbortHandle,
    writer: AbortHandle,
}

impl Drop for DeviceConnection {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

async fn read_nci_segment<R: AsyncRead + Unpin>(rx: &mut R) -> Result<NciPacket, IoError> {
    const HEADER_SIZE: usize = 3;
    let mut header_bytes = [0; HEADER_SIZE];
    rx.read_exact(&mut header_bytes).await?;
    let header = nci::PacketHeader::decode_full(&header_bytes)?;
    let mut payload_bytes = vec![0; usize::from(header.payload_length())];
    rx.read_exact(&mut payload_bytes).await?;
    Ok([header_bytes.as_slice(), &payload_bytes].concat())
}

async fn read_rf_frame<R: AsyncRead + Unpin>(rx: &mut R) -> Result<Vec<u8>, IoError> {
    const LENGTH_HEADER_SIZE: usize = size_of::<u16>();
    let mut header_bytes = [0; LENGTH_HEADER_SIZE];
    rx.read_exact(&mut header_bytes).await?;
    let mut packet_bytes = vec![0; usize::from(u16::from_le_bytes(header_bytes))];
    rx.read_exact(&mut packet_bytes).await?;
    Ok(packet_bytes)
}

async fn write_rf_frame<W: AsyncWrite + Unpin>(
    tx: &mut W,
    packet: &rf::RfPacket,
) -> Result<(), IoError> {
    let bytes = packet.encode_to_vec()?;
    let packet_length = u16::try_from(bytes.len()).map_err(|_| IoError::RfPacketTooLong {
        actual: bytes.len(),
        max: usize::from(u16::MAX),
    })?;
    tx.write_all(&packet_length.to_le_bytes()).await?;
    tx.write_all(&bytes).await?;
    Ok(())
}

/// Manages async device reader/writer tasks and bridges them to a [`Casimir`] scene.
pub struct Transport {
    event_tx: mpsc::UnboundedSender<DeviceEvent>,
    event_rx: mpsc::UnboundedReceiver<DeviceEvent>,
    connections: HashMap<Id, DeviceConnection>,
}

impl Transport {
    pub fn new() -> Self {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        Transport { event_tx, event_rx, connections: HashMap::new() }
    }

    /// Spawn reader and writer tasks bridging an NCI byte stream for device `id`.
    pub fn attach_nci<R, W>(&mut self, id: Id, mut rx: R, mut tx: W)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<NciPacket>();

        let reader_event_tx = self.event_tx.clone();
        let reader = tokio::spawn(async move {
            loop {
                match read_nci_segment(&mut rx).await {
                    Ok(segment) => {
                        if reader_event_tx
                            .send(DeviceEvent { id, kind: DeviceEventKind::NciSegment(segment) })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = reader_event_tx
                            .send(DeviceEvent { id, kind: DeviceEventKind::Disconnected(err) });
                        return;
                    }
                }
            }
        })
        .abort_handle();

        let writer_event_tx = self.event_tx.clone();
        let writer = tokio::spawn(async move {
            while let Some(segment) = out_rx.recv().await {
                if let Err(err) = tx.write_all(&segment).await {
                    let _ = writer_event_tx
                        .send(DeviceEvent { id, kind: DeviceEventKind::Disconnected(err.into()) });
                    break;
                }
            }
        })
        .abort_handle();

        self.connections
            .insert(id, DeviceConnection { sink: DeviceSink::Nci(out_tx), reader, writer });
    }

    /// Spawn reader and writer tasks bridging a length-prefixed RF byte stream for device `id`.
    pub fn attach_rf<R, W>(&mut self, id: Id, mut rx: R, mut tx: W)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<rf::RfPacket>();

        let reader_event_tx = self.event_tx.clone();
        let reader = tokio::spawn(async move {
            loop {
                match read_rf_frame(&mut rx).await {
                    Ok(bytes) => {
                        if reader_event_tx
                            .send(DeviceEvent { id, kind: DeviceEventKind::RfPacket(bytes) })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = reader_event_tx
                            .send(DeviceEvent { id, kind: DeviceEventKind::Disconnected(err) });
                        return;
                    }
                }
            }
        })
        .abort_handle();

        let writer_event_tx = self.event_tx.clone();
        let writer = tokio::spawn(async move {
            while let Some(packet) = out_rx.recv().await {
                if let Err(err) = write_rf_frame(&mut tx, &packet).await {
                    let _ = writer_event_tx
                        .send(DeviceEvent { id, kind: DeviceEventKind::Disconnected(err) });
                    break;
                }
            }
        })
        .abort_handle();

        self.connections
            .insert(id, DeviceConnection { sink: DeviceSink::Rf(out_tx), reader, writer });
    }

    /// Receive the next incoming socket event.
    pub async fn next_event(&mut self) -> Option<DeviceEvent> {
        self.event_rx.recv().await
    }

    /// Process one socket event against `casimir`, dropping the device on error or
    /// disconnect. Returns the removed device ID if a device was disconnected.
    pub fn handle_event(
        &mut self,
        casimir: &mut Casimir,
        event: DeviceEvent,
        now: Instant,
    ) -> Option<Id> {
        let id = event.id;
        if !self.connections.contains_key(&id) {
            return None;
        }
        match event.kind {
            DeviceEventKind::NciSegment(segment) => {
                if let Err(err) = casimir.handle_nci(id, &segment, now) {
                    warn!("dropping device {id}: {err}");
                    self.connections.remove(&id);
                    return casimir.remove_device(id, now).then_some(id);
                }
                None
            }
            DeviceEventKind::RfPacket(bytes) => {
                if let Err(err) = casimir.handle_rf_bytes(id, &bytes, now) {
                    warn!("dropping device {id}: {err}");
                    self.connections.remove(&id);
                    return casimir.remove_device(id, now).then_some(id);
                }
                None
            }
            DeviceEventKind::Disconnected(err) => {
                warn!("dropping device {id}: {err}");
                self.connections.remove(&id);
                casimir.remove_device(id, now).then_some(id)
            }
        }
    }

    /// Forward all queued NCI segments and RF packets from `casimir` to device sinks.
    pub fn drain_outputs(&self, casimir: &mut Casimir) {
        for (id, segment) in casimir.drain_nci() {
            if let Some(DeviceConnection { sink: DeviceSink::Nci(tx), .. }) =
                self.connections.get(&id)
            {
                let _ = tx.send(segment);
            }
        }
        for (id, packet) in casimir.drain_rf() {
            if let Some(DeviceConnection { sink: DeviceSink::Rf(tx), .. }) =
                self.connections.get(&id)
            {
                let _ = tx.send(packet);
            }
        }
    }

    /// Sleep until `deadline` (or pend forever when `None`) and return a timestamp
    /// at least as late as `deadline`.
    pub async fn wait_for_tick(deadline: Option<Instant>) -> Instant {
        match deadline {
            Some(deadline) => {
                tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                tokio::time::Instant::now().into_std().max(deadline)
            }
            None => std::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_nci_segment_stream_roundtrip() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let mut packet = vec![0x20, 0x02, 0x00];
        packet.extend(0u8..=255);
        packet.extend([0xaa, 0xbb, 0xcc, 0xdd]);

        for segment in nci::segment(&packet).unwrap() {
            client.write_all(&segment).await.unwrap();
        }
        let seg1 = read_nci_segment(&mut server).await.unwrap();
        let seg2 = read_nci_segment(&mut server).await.unwrap();

        assert_eq!(seg1, [&[0x30, 0x02, 255], &packet[3..258]].concat());
        assert_eq!(seg2, [&[0x20, 0x02, 5], &packet[258..]].concat());
    }

    #[tokio::test]
    async fn test_rf_frame_roundtrip() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        let pkt: rf::RfPacket = rf::FieldInfo {
            sender: 7,
            receiver: 8,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::Undetermined,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            field_status: rf::FieldStatus::FieldOn,
        }
        .try_into()
        .unwrap();

        write_rf_frame(&mut client, &pkt).await.unwrap();
        let raw = read_rf_frame(&mut server).await.unwrap();
        let (decoded, _) = rf::RfPacket::decode(&raw).unwrap();
        assert_eq!(decoded.sender(), 7);
        assert_eq!(decoded.receiver(), 8);
    }

    #[tokio::test]
    async fn test_handle_event_drops_device_once_and_aborts_stalled_writer() {
        let mut casimir = Casimir::new();
        let mut transport = Transport::new();
        let sender = casimir.add_rf_device().unwrap();
        let stalled = casimir.add_rf_device().unwrap();
        let (mut client_tx, server_rx) = tokio::io::duplex(64);
        let (server_tx, mut client_rx) = tokio::io::duplex(1);

        transport.attach_rf(stalled, server_rx, server_tx);
        let now = Instant::now();
        let pkt: rf::RfPacket = rf::FieldInfo {
            sender,
            receiver: stalled,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::Undetermined,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            field_status: rf::FieldStatus::FieldOn,
        }
        .try_into()
        .unwrap();
        casimir.handle_rf(pkt, now).unwrap();
        transport.drain_outputs(&mut casimir);
        tokio::task::yield_now().await;

        let two_short_frames = [1, 0, 0xaa, 1, 0, 0xbb];
        client_tx.write_all(&two_short_frames).await.unwrap();

        let first = transport.next_event().await.unwrap();
        let second = transport.next_event().await.unwrap();

        assert_eq!(transport.handle_event(&mut casimir, first, now), Some(stalled));
        assert_eq!(transport.handle_event(&mut casimir, second, now), None);

        let mut received = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            client_rx.read_to_end(&mut received),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(received.len() <= 1);
    }
}
