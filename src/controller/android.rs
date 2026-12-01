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

use crate::packets::{nci, rf};
use anyhow::Result;
use core::time::Duration;
use log::info;
use std::convert::TryFrom;
use std::time::Instant;

use super::{Controller, RfExitFrame, RfState, State};

const NUMBER_OF_SUPPORTED_EXIT_FRAMES: u8 = 5;
const EXIT_FRAME_QUALIFIER_TECHNOLOGY_MASK: u8 = 0b0000_0011;
const EXIT_FRAME_QUALIFIER_PREFIX_MATCHING_MASK: u8 = 0b0001_0000;

impl State {
    pub(super) fn polling_frame_timestamp(&self, now: Instant) -> [u8; 4] {
        u32::try_from(
            now.saturating_duration_since(self.start_time).as_micros() & u128::from(u32::MAX),
        )
        .expect("masked to 32 bits")
        .to_be_bytes()
    }
}

impl Controller {
    pub(super) fn android_caps(&mut self, _cmd: nci::AndroidGetCapsCommand) -> Result<()> {
        info!("[{}] ANDROID_GET_CAPS_CMD", self.id);
        let cap_tlvs = vec![
            nci::CapTlv { t: nci::CapTlvType::PassiveObserverMode, v: vec![2] },
            nci::CapTlv { t: nci::CapTlvType::PollingFrameNotification, v: vec![1] },
            nci::CapTlv { t: nci::CapTlvType::AutotransactPollingLoopFilter, v: vec![1] },
            nci::CapTlv {
                t: nci::CapTlvType::NumberOfExitFramesSupported,
                v: vec![NUMBER_OF_SUPPORTED_EXIT_FRAMES],
            },
        ];
        self.send_control(nci::AndroidGetCapsResponse {
            status: nci::Status::Ok,
            android_version: 0,
            tlvs: cap_tlvs,
        })?;
        Ok(())
    }

    pub(super) fn android_passive_observe_mode(
        &mut self,
        cmd: &nci::AndroidPassiveObserveModeCommand,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] ANDROID_PASSIVE_OBSERVE_MODE_CMD", self.id);
        info!("     Mode: {:?}", cmd.passive_observe_mode());

        self.state.passive_observe_mode =
            if cmd.passive_observe_mode() == nci::PassiveObserveMode::Disable {
                u8::from(nci::PassiveObserveMode::Disable)
            } else {
                u8::from(nci::TechnologyMask::AllOn)
            };
        self.state.last_observe_mode_state = None;
        self.state.exit_frame_start_time = None;
        self.sync_observe_mode_timers(now);
        self.send_control(nci::AndroidPassiveObserveModeResponse { status: nci::Status::Ok })?;
        Ok(())
    }

    pub(super) fn android_set_passive_observer_tech(
        &mut self,
        cmd: &nci::AndroidSetPassiveObserverTechCommand,
        now: Instant,
    ) -> Result<()> {
        info!("[{}] ANDROID_SET_PASSIVE_OBSERVER_TECH_CMD", self.id);
        info!("     Mask: {:#b}", cmd.tech_mask());

        self.state.passive_observe_mode = cmd.tech_mask();
        self.state.last_observe_mode_state = None;
        self.state.exit_frame_start_time = None;
        self.sync_observe_mode_timers(now);

        self.send_control(nci::AndroidPassiveObserveModeResponse { status: nci::Status::Ok })?;
        Ok(())
    }

    pub(super) fn android_query_passive_observe_mode(
        &mut self,
        _cmd: &nci::AndroidQueryPassiveObserveModeCommand,
    ) -> Result<()> {
        info!("[{}] ANDROID_QUERY_PASSIVE_OBSERVE_MODE_CMD", self.id);
        info!("     Observe mode state: {:#b}", self.state.passive_observe_mode);

        self.send_control(nci::AndroidQueryPassiveObserveModeResponse {
            status: nci::Status::Ok,
            passive_observe_mode: self.state.passive_observe_mode,
        })?;
        Ok(())
    }

    pub(super) fn android_set_passive_observer_exit_frames(
        &mut self,
        cmd: &nci::AndroidSetPassiveObserverExitFrameCommand,
    ) -> Result<()> {
        info!("[{}] ANDROID_SET_PASSIVE_OBSERVER_EXIT_FRAMES_CMD", self.id);

        if self.state.rf_state == RfState::Idle || self.state.rf_state == RfState::Discovery {
            self.state.exit_frame_timeout =
                Duration::from_millis(u64::from(u16::from_le(cmd.timeout())));
            let incoming_frames = cmd.exit_frames();
            info!("number of exit frames {}", incoming_frames.len());
            self.state.exit_frames = incoming_frames
                .iter()
                .map(|frame| {
                    let Some((&power_states, rest)) = frame.field_value.split_first() else {
                        anyhow::bail!("empty exit frame field_value");
                    };
                    let (data_slice, mask_slice) = rest.split_at(rest.len() / 2);

                    let exit_frame = RfExitFrame {
                        power_states,
                        data: data_slice.to_vec(),
                        mask: mask_slice.to_vec(),
                        rf_technology: rf::Technology::from_u8(
                            frame.qualifier_type & EXIT_FRAME_QUALIFIER_TECHNOLOGY_MASK,
                        ),
                        is_prefix_matching_allowed: frame.qualifier_type
                            & EXIT_FRAME_QUALIFIER_PREFIX_MATCHING_MASK
                            != 0,
                    };
                    info!("Added exit frame {exit_frame:?}");
                    Ok(exit_frame)
                })
                .collect::<Result<Vec<_>>>()?;

            self.send_control(nci::AndroidSetPassiveObserverExitFrameResponse {
                status: nci::Status::Ok,
            })?;
            return Ok(());
        }
        self.send_control(nci::AndroidSetPassiveObserverExitFrameResponse {
            status: nci::Status::SemanticError,
        })?;
        Ok(())
    }

    pub(super) fn has_exit_frame(
        &mut self,
        polling_frame_data: &[u8],
        rf_technology: rf::Technology,
    ) -> bool {
        'frame_loop: for exit_frame in &self.state.exit_frames {
            if rf_technology != exit_frame.rf_technology {
                continue;
            }

            if polling_frame_data.len() < exit_frame.data.len() {
                continue 'frame_loop;
            }
            for ((&expected, &actual), &mask) in
                exit_frame.data.iter().zip(polling_frame_data.iter()).zip(exit_frame.mask.iter())
            {
                if expected != (actual & mask) {
                    continue 'frame_loop;
                }
            }
            // TODO(johnrjohn) Check if power state matches.

            // If the lengths do not match, or if prefix matching is not allowed, it means there
            // is unmatched data in the polling frame and this isn't a match.
            if exit_frame.data.len() == polling_frame_data.len()
                || exit_frame.is_prefix_matching_allowed
            {
                info!(
                    "Exit frame matched! PollingFrame: {polling_frame_data:?}, ExitFrame {exit_frame:?}"
                );
                return true;
            }
        }
        false
    }
}
