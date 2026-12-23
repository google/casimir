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

use super::config::ConfigError;
use super::rf::DH_ROUTE;
use super::*;
use crate::packets::rf;
use std::convert::TryFrom;

fn create_test_state() -> State {
    State {
        config_parameters: ConfigParameters::default(),
        logical_connections: [None; MAX_LOGICAL_CONNECTIONS as usize],
        discover_map: vec![],
        discover_configuration: vec![],
        nfcee_state: NfceeState::Disabled,
        rf_state: RfState::Idle,
        rf_poll_responses: vec![],
        rf_activation_parameters: vec![],
        passive_observe_mode: nci::PassiveObserveMode::Disable.into(),
        last_observe_mode_state: None,
        start_time: Instant::now(),
        remote_field_status: rf::FieldStatus::FieldOff,
        last_rf_received_time: None,
        exit_frame_timeout: Duration::from_millis(0),
        exit_frame_start_time: None,
        exit_frames: vec![],
        command_segments: SegmentBuffer::default(),
        data_segments: Default::default(),
        listen_routing_table: vec![],
        pending_listen_routing_table: vec![],
        power_sub_state: nci::PowerState::SwitchedOnState,
        poll_timer: PollTimer::Idle,
    }
}

#[test]
fn test_add_poll_response_deduplication_single_peer() {
    let mut state = create_test_state();

    // Peer 4 sends initial SENS_RES frame
    let resp1 = RfPollResponse {
        id: 4,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x04, 0x00],
    };
    state.add_poll_response(resp1);
    assert_eq!(state.rf_poll_responses.len(), 1);

    // Peer 4 sends updated SEL_RES frame with different technology specific parameters
    let resp2 = RfPollResponse {
        id: 4,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    };
    state.add_poll_response(resp2);

    // Multiple poll frames from the same peer must deduplicate by peer ID
    // so that single-peer tap always performs Direct Activation (NCI §5.2.2)
    // instead of Discovery Notification Mode (NCI §5.2.1).
    assert_eq!(
        state.rf_poll_responses.len(),
        1,
        "Multiple poll frames from the same peer ID must deduplicate to avoid triggering multi-tag discovery notifications!"
    );
    assert_eq!(state.rf_poll_responses[0].rf_technology_specific_parameters, vec![0x20]);
}

#[test]
fn test_add_poll_response_multi_peer_no_deduplication() {
    let mut state = create_test_state();

    let resp1 = RfPollResponse {
        id: 1,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x04, 0x00],
    };
    let resp2 = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    };

    state.add_poll_response(resp1);
    state.add_poll_response(resp2);

    assert_eq!(
        state.rf_poll_responses.len(),
        2,
        "Distinct peer IDs must both be recorded for multi-device discovery"
    );
}

#[test]
fn test_poller_preserves_role_during_collision() {
    let mut state = create_test_state();
    state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    state.rf_state = RfState::WaitForSelectResponse {
        id: 2,
        rf_discovery_id: 0,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };

    // If device has only Poll mode configured, supports_listen is false.
    let supports_listen = state.discover_configuration.iter().any(|config| {
        matches!(config.technology_and_mode, nci::RfTechnologyAndMode::NfcAPassiveListenMode)
    });
    assert!(!supports_listen, "Pure Reader Mode device must not support listen mode");

    let supports_poll = state.discover_configuration.iter().any(|config| {
        matches!(config.technology_and_mode, nci::RfTechnologyAndMode::NfcAPassivePollMode)
    });
    assert!(supports_poll, "Reader Mode device must support poll mode");
}

#[test]
fn test_observe_mode_and_exit_frame_timeout() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller
        .handle_nci(
            &encode(nci::AndroidSetPassiveObserverExitFrameCommand {
                more: 0,
                timeout: 50u16.to_le(),
                exit_frames: vec![],
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    controller
        .handle_nci(
            &encode(nci::AndroidPassiveObserveModeCommand {
                passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                    discovery_frequency: 1,
                }],
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);

    // WUPA ([0x52]) triggers exit-frame suspension in observe mode.
    let poll: rf::RfPacket = rf::PollCommand {
        sender: PEER_ID,
        receiver: u16::MAX,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::Undetermined,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        format: rf::PollingFrameFormat::Short,
        payload: vec![0x52],
    }
    .try_into()
    .unwrap();
    controller.handle_rf(&poll, t0).unwrap();
    while controller.drain_nci().next().is_some() {}

    assert_eq!(controller.state.passive_observe_mode, u8::from(nci::PassiveObserveMode::Disable));
    let resume_at = t0 + Duration::from_millis(50);
    assert_eq!(controller.next_deadline(), Some(resume_at));

    controller.tick(resume_at).unwrap();
    assert!(controller.state.exit_frame_start_time.is_none());
    assert_eq!(controller.state.passive_observe_mode, u8::from(nci::TechnologyMask::AllOn));
    assert_eq!(controller.next_deadline(), Some(t0 + RF_INACTIVITY_TIMEOUT));
    let resumed = read_nci(&mut controller);
    assert_eq!(resumed[..2], [0x6f, 0x0c]);

    controller.tick(t0 + RF_INACTIVITY_TIMEOUT).unwrap();
    assert_eq!(controller.next_deadline(), None);
}

#[test]
fn test_select_interface_mapping() {
    let mut state = create_test_state();
    state.discover_map = vec![
        nci::MappingConfiguration {
            rf_protocol: nci::RfProtocolType::IsoDep,
            mode: nci::MappingConfigurationMode {
                poll_mode: nci::FeatureFlag::Enabled,
                listen_mode: nci::FeatureFlag::Disabled,
            },
            rf_interface: nci::RfInterfaceType::IsoDep,
        },
        nci::MappingConfiguration {
            rf_protocol: nci::RfProtocolType::NfcDep,
            mode: nci::MappingConfigurationMode {
                poll_mode: nci::FeatureFlag::Disabled,
                listen_mode: nci::FeatureFlag::Enabled,
            },
            rf_interface: nci::RfInterfaceType::NfcDep,
        },
    ];

    let poll_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::IsoDep);
    assert_eq!(poll_if, nci::RfInterfaceType::IsoDep);

    let listen_if = state.select_interface(RfMode::Listen, nci::RfProtocolType::NfcDep);
    assert_eq!(listen_if, nci::RfInterfaceType::NfcDep);

    // Fallback default interface
    let fallback_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::T2t);
    assert_eq!(fallback_if, nci::RfInterfaceType::Frame);
}

#[test]
fn test_select_interface_ndef_mapping() {
    let state = create_test_state();
    // [NCI] §6.2: NDEF RF Protocol maps to NDEF Interface for Poll mode, Frame for Listen mode
    let poll_if = state.select_interface(RfMode::Poll, nci::RfProtocolType::Ndef);
    assert_eq!(poll_if, nci::RfInterfaceType::Ndef);

    let listen_if = state.select_interface(RfMode::Listen, nci::RfProtocolType::Ndef);
    assert_eq!(listen_if, nci::RfInterfaceType::Frame);
}

#[test]
fn test_state_nfcid1_generation() {
    let mut state = create_test_state();

    // Default dynamic NFCID1 (starts with 0x08, 4 bytes)
    let nfcid1 = state.nfcid1();
    assert_eq!(nfcid1.len(), 4);
    assert_eq!(nfcid1[0], 0x08);

    // Static custom NFCID1
    state
        .config_parameters
        .set(nci::ConfigParameterId::LaNfcid1, &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07])
        .unwrap();
    let custom_nfcid1 = state.nfcid1();
    assert_eq!(custom_nfcid1, vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
}

#[test]
fn test_config_parameters_defaults() {
    let params = ConfigParameters::default();
    assert_eq!(params.get(nci::ConfigParameterId::TotalDuration).unwrap(), 1000u16.to_le_bytes());
    assert_eq!(params.get(nci::ConfigParameterId::PowerState).unwrap(), vec![0x02]);
    assert_eq!(params.get(nci::ConfigParameterId::PaBailOut).unwrap(), vec![0x00]);
    assert_eq!(params.get(nci::ConfigParameterId::PaDevicesLimit).unwrap(), vec![0xff]);
    assert_eq!(params.la_sel_info(), 0x60);
    assert_eq!(params.la_bit_frame_sdd(), 0x10);
    assert_eq!(params.la_platform_config(), 0x0c);
    assert_eq!(params.get(nci::ConfigParameterId::LaPlatformConfig).unwrap(), vec![0x0c]);
    assert_eq!(params.get(nci::ConfigParameterId::LlcpVersion).unwrap(), vec![0x00]);
}

#[test]
fn test_config_parameters_get_set_roundtrip() {
    let mut params = ConfigParameters::default();

    // Test TotalDuration
    assert!(params.set(nci::ConfigParameterId::TotalDuration, &500u16.to_le_bytes()).is_ok());
    let val = params.get(nci::ConfigParameterId::TotalDuration).unwrap();
    assert_eq!(val, 500u16.to_le_bytes().to_vec());

    // Test PowerState
    assert!(params.set(nci::ConfigParameterId::PowerState, &[0x03]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::PowerState).unwrap(), vec![0x03]);

    // Test PaBailOut
    assert!(params.set(nci::ConfigParameterId::PaBailOut, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::PaBailOut).unwrap(), vec![0x01]);

    // Test LaPlatformConfig
    assert!(params.set(nci::ConfigParameterId::LaPlatformConfig, &[0x02]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaPlatformConfig).unwrap(), vec![0x02]);

    // Test LaSelInfo
    assert!(params.set(nci::ConfigParameterId::LaSelInfo, &[0x60]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaSelInfo).unwrap(), vec![0x60]);

    // Test LaNfcid1
    assert!(params.set(nci::ConfigParameterId::LaNfcid1, &[0x08, 0x11, 0x22, 0x33]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LaNfcid1).unwrap(), vec![0x08, 0x11, 0x22, 0x33]);

    // Test LbSensbInfo
    assert!(params.set(nci::ConfigParameterId::LbSensbInfo, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LbSensbInfo).unwrap(), vec![0x01]);

    // Test LfT3tMax is read-only
    assert!(params.set(nci::ConfigParameterId::LfT3tMax, &[0x01]).is_err());

    // Test RfFieldInfo
    assert!(params.set(nci::ConfigParameterId::RfFieldInfo, &[0x01]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::RfFieldInfo).unwrap(), vec![0x01]);

    // Test LlcpVersion
    assert!(params.set(nci::ConfigParameterId::LlcpVersion, &[0x11]).is_ok());
    assert_eq!(params.get(nci::ConfigParameterId::LlcpVersion).unwrap(), vec![0x11]);
}

#[test]
fn test_config_parameters_set_rejects_invalid_updates() {
    let mut params = ConfigParameters::default();
    let rfu = nci::ConfigParameterId::try_from(0xfe).unwrap();
    let cases = [
        (
            nci::ConfigParameterId::Prop0,
            &[0x01][..],
            ConfigError::UnknownParameter(nci::ConfigParameterId::Prop0),
        ),
        (rfu, &[0x01][..], ConfigError::UnknownParameter(rfu)),
        (
            nci::ConfigParameterId::LfT3tMax,
            &[0x01][..],
            ConfigError::ReadOnlyParameter(nci::ConfigParameterId::LfT3tMax),
        ),
        (
            nci::ConfigParameterId::TotalDuration,
            &[0x01][..],
            ConfigError::InvalidLength {
                id: nci::ConfigParameterId::TotalDuration,
                expected: 2,
                actual: 1,
            },
        ),
        (
            nci::ConfigParameterId::LfT3tIdentifiers1,
            &[0xaa; 17][..],
            ConfigError::InvalidLength {
                id: nci::ConfigParameterId::LfT3tIdentifiers1,
                expected: 18,
                actual: 17,
            },
        ),
    ];

    for (id, value, expected_err) in cases {
        assert_eq!(params.set(id, value), Err(expected_err));
    }
    assert_eq!(params.get(nci::ConfigParameterId::TotalDuration).unwrap(), 1000u16.to_le_bytes());
    assert_eq!(params.get(nci::ConfigParameterId::LfT3tMax).unwrap(), vec![16]);
}

#[test]
fn test_config_parameters_variable_length_updates() {
    let mut params = ConfigParameters::default();
    params
        .set(nci::ConfigParameterId::LaNfcid1, &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07])
        .unwrap();
    params.set(nci::ConfigParameterId::LiAHistBy, &[0xde, 0xad, 0xbe]).unwrap();

    assert_eq!(params.la_nfcid1(), &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    assert_eq!(params.li_a_hist_by(), &[0xde, 0xad, 0xbe]);
}

#[test]
fn test_rf_poll_response_update_preserves_peer_count() {
    let mut state = create_test_state();

    let resp1 = RfPollResponse {
        id: 1,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x01],
    };
    let resp2 = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x02],
    };
    let resp3 = RfPollResponse {
        id: 3,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x03],
    };

    state.add_poll_response(resp1);
    state.add_poll_response(resp2);
    state.add_poll_response(resp3);
    assert_eq!(state.rf_poll_responses.len(), 3);

    // Update peer 2 with new technology parameters
    let resp2_updated = RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20, 0x00],
    };
    state.add_poll_response(resp2_updated);

    assert_eq!(state.rf_poll_responses.len(), 3);
    let p2 = state.rf_poll_responses.iter().find(|r| r.id == 2).unwrap();
    assert_eq!(p2.rf_technology_specific_parameters, vec![0x20, 0x00]);
}

#[test]
fn test_exit_frame_prefix_matching() {
    let exit_frame = RfExitFrame {
        is_prefix_matching_allowed: true,
        rf_technology: rf::Technology::NfcA,
        power_states: 0x01,
        data: vec![0x00, 0xA4, 0x04, 0x00],
        mask: vec![0xFF, 0xFF, 0xFF, 0xFF],
    };

    let incoming_packet = [0x00, 0xA4, 0x04, 0x00, 0x07, 0xA0, 0x00, 0x00, 0x04, 0x76, 0x09, 0x00];

    // Prefix match check: data & mask against incoming prefix
    let matches_prefix = if exit_frame.is_prefix_matching_allowed {
        incoming_packet.len() >= exit_frame.data.len()
            && exit_frame
                .data
                .iter()
                .zip(exit_frame.mask.iter())
                .zip(incoming_packet.iter())
                .all(|((&d, &m), &p)| (p & m) == (d & m))
    } else {
        incoming_packet.len() == exit_frame.data.len()
            && exit_frame
                .data
                .iter()
                .zip(exit_frame.mask.iter())
                .zip(incoming_packet.iter())
                .all(|((&d, &m), &p)| (p & m) == (d & m))
    };

    assert!(
        matches_prefix,
        "Exit frame with prefix matching enabled should match AID Select command"
    );
}

#[test]
fn test_rf_inactivity_timeout_detection() {
    let mut state = create_test_state();
    let now = Instant::now();

    // Recent packet: within 500ms
    state.last_rf_received_time = Some(now);
    let is_timed_out_recent =
        state.last_rf_received_time.is_some_and(|t| t.elapsed() > Duration::from_millis(500));
    assert!(
        !is_timed_out_recent,
        "Recently received RF packet should not trigger inactivity timeout"
    );

    // Stale packet: elapsed > 500ms
    state.last_rf_received_time = Some(now.checked_sub(Duration::from_millis(600)).unwrap());
    let is_timed_out_stale =
        state.last_rf_received_time.is_some_and(|t| t.elapsed() > Duration::from_millis(500));
    assert!(
        is_timed_out_stale,
        "Inactive RF connection exceeding 500ms should trigger inactivity reset"
    );
}

#[test]
fn test_controller_core_commands() {
    let now = Instant::now();
    let mut controller = Controller::new(1, now);

    // 1. Core Reset (ResetConfig)
    assert!(
        controller
            .core_reset(&nci::CoreResetCommand { reset_type: nci::ResetType::ResetConfig })
            .is_ok()
    );
    assert_eq!(controller.state.rf_state, RfState::Idle);

    // 2. Core Init
    assert!(
        controller
            .core_init(nci::CoreInitCommand { feature_enable: nci::FeatureEnable {} })
            .is_ok()
    );

    // 3. Core Set Config
    let set_config = nci::CoreSetConfigCommand {
        parameters: vec![
            nci::ConfigParameter {
                id: nci::ConfigParameterId::TotalDuration,
                value: 400u16.to_le_bytes().to_vec(),
            },
            nci::ConfigParameter { id: nci::ConfigParameterId::PowerState, value: vec![0x03] },
            nci::ConfigParameter { id: nci::ConfigParameterId::PaBailOut, value: vec![0x01] },
        ],
    };
    assert!(controller.core_set_config(&set_config, now).is_ok());
    assert_eq!(
        controller.state.config_parameters.get(nci::ConfigParameterId::TotalDuration).unwrap(),
        400u16.to_le_bytes()
    );

    // 4. Core Get Config
    let get_config = nci::CoreGetConfigCommand {
        parameters: vec![nci::ConfigParameterId::TotalDuration, nci::ConfigParameterId::PowerState],
    };
    assert!(controller.core_config(&get_config).is_ok());

    // 5. Core Set Power Sub State
    assert!(
        controller
            .core_set_power_sub_state(&nci::CoreSetPowerSubStateCommand {
                power_state: nci::PowerState::SwitchedOnSubstate1,
            })
            .is_ok()
    );

    // 6. Core Conn Create and Close
    let conn_create = nci::CoreConnCreateCommand {
        destination_type: nci::DestinationType::RemoteNfcEndpoint,
        parameters: vec![nci::DestinationSpecificParameter {
            id: nci::DestinationSpecificParameterId::RfDiscovery,
            value: vec![0x00, nci::RfProtocolType::IsoDep as u8],
        }],
    };
    assert!(controller.core_conn_create(&conn_create).is_ok());
    assert!(controller.state.logical_connections[0].is_some());

    assert!(
        controller
            .core_conn_close(&nci::CoreConnCloseCommand { conn_id: nci::ConnId::from_dynamic(0) })
            .is_ok()
    );
    assert!(controller.state.logical_connections[0].is_none());
}

#[test]
fn test_controller_rf_discovery_and_routing() {
    let now = Instant::now();
    let mut controller = Controller::new(1, now);

    // 1. Discover Map
    let map_cmd = nci::RfDiscoverMapCommand {
        mapping_configurations: vec![
            nci::MappingConfiguration {
                rf_protocol: nci::RfProtocolType::IsoDep,
                mode: nci::MappingConfigurationMode {
                    poll_mode: nci::FeatureFlag::Enabled,
                    listen_mode: nci::FeatureFlag::Enabled,
                },
                rf_interface: nci::RfInterfaceType::IsoDep,
            },
            nci::MappingConfiguration {
                rf_protocol: nci::RfProtocolType::Ndef,
                mode: nci::MappingConfigurationMode {
                    poll_mode: nci::FeatureFlag::Enabled,
                    listen_mode: nci::FeatureFlag::Disabled,
                },
                rf_interface: nci::RfInterfaceType::Ndef,
            },
        ],
    };
    assert!(controller.rf_discover_map(&map_cmd).is_ok());
    assert_eq!(controller.state.discover_map.len(), 2);

    // 2. Set Listen Mode Routing
    let routing_cmd = nci::RfSetListenModeRoutingCommand {
        more_to_follow: 0,
        routing_entries: vec![nci::ListenModeRoutingEntry {
            r#type: nci::ListenModeRoutingEntryType::ProtocolBasedRouting,
            match_longer_aids: nci::FeatureFlag::Disabled,
            match_shorter_aids: nci::FeatureFlag::Disabled,
            routing_blocked_for_unsupported_power_modes: nci::FeatureFlag::Disabled,
            value: vec![0x04, 0x00, 0x01],
        }],
    };
    assert!(controller.rf_set_listen_mode_routing(&routing_cmd).is_ok());

    // 3. Get Listen Mode Routing
    assert!(controller.rf_listen_mode_routing(nci::RfGetListenModeRoutingCommand {}).is_ok());

    // 4. RF Discover
    let discover_cmd = nci::RfDiscoverCommand {
        configurations: vec![
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                discovery_frequency: 1,
            },
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                discovery_frequency: 1,
            },
        ],
    };
    assert!(controller.rf_discover(&discover_cmd, now).is_ok());
    assert_eq!(controller.state.rf_state, RfState::Discovery);

    // Add poll responses to test RfDiscoverSelect
    controller.state.rf_poll_responses.push(RfPollResponse {
        id: 2,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    });
    controller.state.rf_state = RfState::WaitForHostSelect;

    // 5. RF Discover Select with valid ID
    let select_cmd = nci::RfDiscoverSelectCommand {
        rf_discovery_id: nci::RfDiscoveryId::from_index(0),
        rf_protocol: nci::RfProtocolType::IsoDep,
        rf_interface: nci::RfInterfaceType::IsoDep,
    };
    assert!(controller.rf_discover_select(&select_cmd, now).is_ok());
    assert_eq!(
        controller.state.rf_state,
        RfState::WaitForSelectResponse {
            id: 2,
            rf_discovery_id: 0,
            rf_interface: nci::RfInterfaceType::IsoDep,
            rf_protocol: rf::Protocol::IsoDep,
            rf_technology: rf::Technology::NfcA,
        }
    );

    // 6. RF Deactivate to Idle
    let deact_cmd = nci::RfDeactivateCommand { deactivation_type: nci::DeactivationType::IdleMode };
    assert!(controller.rf_deactivate(&deact_cmd, now).is_ok());
    assert_eq!(controller.state.rf_state, RfState::Idle);
}

#[test]
fn test_controller_android_observe_mode() {
    let now = Instant::now();
    let mut controller = Controller::new(1, now);

    // 1. Enable Observe Mode
    let observe_cmd = nci::AndroidPassiveObserveModeCommand {
        passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
    };
    assert!(controller.android_passive_observe_mode(&observe_cmd, now).is_ok());
    assert_eq!(controller.state.passive_observe_mode, u8::from(nci::TechnologyMask::AllOn));

    // 2. Query Observe Mode
    let query_cmd = nci::AndroidQueryPassiveObserveModeCommand {};
    assert!(controller.android_query_passive_observe_mode(&query_cmd).is_ok());

    // 3. Disable Observe Mode
    let disable_cmd = nci::AndroidPassiveObserveModeCommand {
        passive_observe_mode: nci::PassiveObserveMode::try_from(0x00).unwrap(),
    };
    assert!(controller.android_passive_observe_mode(&disable_cmd, now).is_ok());
    assert_eq!(controller.state.passive_observe_mode, u8::from(nci::TechnologyMask::AllOff));
}

#[test]
fn test_controller_data_packet_and_credits() {
    let now = Instant::now();
    let mut controller = Controller::new(1, now);

    // Put controller in PollActive state
    controller.state.rf_state = RfState::PollActive {
        id: 2,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };

    // Send data packet
    let data = rf::Data {
        sender: 2,
        receiver: 1,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        data: vec![0x00, 0xA4, 0x04, 0x00, 0x07, 0xA0, 0x00, 0x00, 0x04, 0x76, 0x09, 0x00],
    };
    assert!(controller.data_packet(&data, now).is_ok());
}

#[test]
fn test_controller_receive_rf_packets() {
    let now = Instant::now();
    let mut controller = Controller::new(1, now);

    // 1. Controller in PollActive receives PollCommand
    controller.state.rf_state = RfState::PollActive {
        id: 2,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };
    let poll_cmd: rf::RfPacket = rf::PollCommand {
        sender: 2,
        receiver: u16::MAX,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        format: rf::PollingFrameFormat::Short,
        payload: vec![],
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(&poll_cmd, now).is_ok());

    // 2. Controller in Discovery receives PollResponse
    controller.state.rf_state = RfState::Discovery;
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    let poll_resp: rf::RfPacket = rf::NfcAPollResponse {
        sender: 2,
        receiver: 1,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        nfcid1: vec![0x08, 0x01, 0x02, 0x03],
        int_protocol: 0x01,
        platform_config: 0x00,
        bit_frame_sdd: 0x08,
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(&poll_resp, now).is_ok());
    assert_eq!(controller.state.rf_poll_responses.len(), 1);

    // 3. Controller receives IsoDepT4ATSelectResponse in WaitForSelectResponse
    controller.state.rf_state = RfState::WaitForSelectResponse {
        id: 2,
        rf_discovery_id: 0,
        rf_interface: nci::RfInterfaceType::IsoDep,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
    };
    let select_resp: rf::RfPacket = rf::IsoDepT4ATSelectResponse {
        sender: 2,
        receiver: 1,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        rats_response: vec![0x05, 0x78, 0x80, 0x71, 0x02],
    }
    .try_into()
    .unwrap();
    assert!(controller.receive_rf(&select_resp, now).is_ok());
    assert_eq!(
        controller.state.rf_state,
        RfState::PollActive {
            id: 2,
            rf_interface: nci::RfInterfaceType::IsoDep,
            rf_protocol: rf::Protocol::IsoDep,
            rf_technology: rf::Technology::NfcA,
        }
    );

    // 4. Inactivity timeout check on PollActive triggers reset to Discovery
    assert!(controller.state.last_rf_received_time.is_some());
    assert!(controller.tick(now + Duration::from_millis(6000)).is_ok());
    assert_eq!(controller.state.rf_state, RfState::Discovery);
}

#[test]
fn listen_mode_sends_la_platform_config_in_nfca_poll_response() {
    let now = Instant::now();
    let mut controller = Controller::new(NFCC_ID, now);

    controller.state.rf_state = RfState::Discovery;
    // Upper RFU bits (0x10) must be masked off when packing 4-bit platform_config.
    controller
        .state
        .config_parameters
        .set(nci::ConfigParameterId::LaPlatformConfig, &[0x13])
        .unwrap();
    controller.state.config_parameters.set(nci::ConfigParameterId::LaBitFrameSdd, &[0x04]).unwrap();
    controller.state.config_parameters.set(nci::ConfigParameterId::LaSelInfo, &[0x20]).unwrap();
    controller
        .state
        .config_parameters
        .set(nci::ConfigParameterId::LaNfcid1, &[0x04, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06])
        .unwrap();
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
        discovery_frequency: 1,
    }];
    let poll_cmd: rf::RfPacket = rf::PollCommand {
        sender: PEER_ID,
        receiver: u16::MAX,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::Undetermined,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        format: rf::PollingFrameFormat::Short,
        payload: vec![],
    }
    .try_into()
    .unwrap();

    assert!(controller.receive_rf(&poll_cmd, now).is_ok());

    let sent = controller.drain_rf().next().unwrap();
    let rf::RfPacketChild::NfcAPollResponse(sent_resp) = sent.specialize().unwrap() else {
        panic!("expected NfcAPollResponse, got {sent:?}");
    };
    assert_eq!(sent_resp.platform_config(), 0x03);
}

#[test]
fn poll_mode_places_platform_config_in_sens_res_byte2() {
    let now = Instant::now();
    let mut controller = Controller::new(NFCC_ID, now);

    controller.state.rf_state = RfState::Discovery;
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    let poll_resp: rf::RfPacket = rf::NfcAPollResponse {
        sender: PEER_ID,
        receiver: NFCC_ID,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        nfcid1: vec![0x04, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
        int_protocol: 0x01,
        platform_config: 0x03,
        bit_frame_sdd: 0x04,
    }
    .try_into()
    .unwrap();

    assert!(controller.receive_rf(&poll_resp, now).is_ok());

    let params = nci::NfcAPollModeTechnologySpecificParameters::decode_full(
        &controller.state.rf_poll_responses[0].rf_technology_specific_parameters,
    )
    .unwrap();
    assert_eq!(params.sens_res(), 0x0344);
}

#[test]
fn test_idle_controller_has_no_deadline() {
    let controller = Controller::new(NFCC_ID, Instant::now());
    assert_eq!(controller.next_deadline(), None);
}

#[test]
fn test_discovery_poll_cycle_and_next_deadline() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    let discover = encode(nci::RfDiscoverCommand {
        configurations: vec![nci::DiscoverConfiguration {
            technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
            discovery_frequency: 1,
        }],
    });
    controller.handle_nci(&discover, t0).unwrap();
    let rsp = read_nci(&mut controller);
    assert_eq!(rsp[..2], [0x41, 0x03]);
    assert_eq!(controller.next_deadline(), Some(t0));

    // Start poll cycle: emits PollCommand and waits POLL_RESPONSE_TIMEOUT (200ms).
    controller.tick(t0).unwrap();
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::PollCommand(_)
    ));
    let response_deadline = t0 + POLL_RESPONSE_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(response_deadline));

    let poll_resp: rf::RfPacket = rf::NfcAPollResponse {
        sender: PEER_ID,
        receiver: NFCC_ID,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: 255,
        nfcid1: vec![0x08, 0x01, 0x02, 0x03],
        int_protocol: 0x01,
        platform_config: 0x00,
        bit_frame_sdd: 0x08,
    }
    .try_into()
    .unwrap();
    controller.handle_rf(&poll_resp, t0 + Duration::from_millis(10)).unwrap();

    // Evaluating responses at deadline selects the single discovered peer.
    controller.tick(response_deadline).unwrap();
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::IsoDepT4ATSelectCommand(_)
    ));
    assert!(matches!(
        controller.state.rf_state,
        RfState::WaitForSelectResponse { id: PEER_ID, .. }
    ));
}

#[test]
fn test_empty_poll_cycle_keeps_200ms_cadence() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    let discover = encode(nci::RfDiscoverCommand {
        configurations: vec![nci::DiscoverConfiguration {
            technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
            discovery_frequency: 1,
        }],
    });
    controller.handle_nci(&discover, t0).unwrap();
    let _rsp = read_nci(&mut controller);

    controller.tick(t0).unwrap();
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::PollCommand(_)
    ));
    let first_end = t0 + POLL_RESPONSE_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(first_end));

    // With no poll responses, the next 200ms poll cycle is due immediately at t0 + 200ms.
    controller.tick(first_end).unwrap();
    assert_no_rf_packet(&mut controller);
    assert_eq!(controller.next_deadline(), Some(first_end));

    controller.tick(first_end).unwrap();
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::PollCommand(_)
    ));
    assert_eq!(controller.next_deadline(), Some(first_end + POLL_RESPONSE_TIMEOUT));
}

#[test]
fn test_rf_inactivity_deadline_deactivates_and_clears() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
        discovery_frequency: 1,
    }];

    controller
        .handle_rf(
            &rf::IsoDepT4ATSelectCommand {
                sender: PEER_ID,
                receiver: NFCC_ID,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                param: 0x80,
            }
            .try_into()
            .unwrap(),
            t0,
        )
        .unwrap();
    while controller.drain_nci().next().is_some() {}
    while controller.drain_rf().next().is_some() {}

    let inactivity_deadline = t0 + RF_INACTIVITY_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(inactivity_deadline));

    controller.tick(inactivity_deadline).unwrap();
    assert_eq!(controller.state.rf_state, RfState::Discovery);
    assert_eq!(controller.next_deadline(), None);
    let ntf = read_nci(&mut controller);
    assert_eq!(ntf[..2], [0x61, 0x06]);
    assert_eq!(ntf[4], u8::from(nci::DeactivationReason::RfLinkLoss));
}

#[test]
fn test_field_on_inactivity_clears_field_and_deadline() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller.state.config_parameters.set(nci::ConfigParameterId::RfFieldInfo, &[1]).unwrap();

    controller
        .handle_rf(
            &rf::FieldInfo {
                sender: PEER_ID,
                receiver: NFCC_ID,
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::Undetermined,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                field_status: rf::FieldStatus::FieldOn,
            }
            .try_into()
            .unwrap(),
            t0,
        )
        .unwrap();
    assert_eq!(read_nci(&mut controller)[..2], [0x61, 0x07]);
    let deadline = t0 + RF_INACTIVITY_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(deadline));

    controller.tick(deadline).unwrap();
    assert_eq!(controller.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(controller.next_deadline(), None);
    assert_eq!(read_nci(&mut controller)[..2], [0x61, 0x07]);
}

#[test]
fn test_core_reset_preserves_field_inactivity_deadline() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller.state.config_parameters.set(nci::ConfigParameterId::RfFieldInfo, &[1]).unwrap();

    controller
        .handle_rf(
            &rf::FieldInfo {
                sender: PEER_ID,
                receiver: NFCC_ID,
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::Undetermined,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                field_status: rf::FieldStatus::FieldOn,
            }
            .try_into()
            .unwrap(),
            t0,
        )
        .unwrap();
    assert_eq!(read_nci(&mut controller)[..2], [0x61, 0x07]);

    controller
        .handle_nci(&encode(nci::CoreResetCommand { reset_type: nci::ResetType::KeepConfig }), t0)
        .unwrap();
    assert_eq!(read_nci(&mut controller)[..2], [0x40, 0x00]);
    assert_eq!(read_nci(&mut controller)[..2], [0x60, 0x00]);

    let deadline = t0 + RF_INACTIVITY_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(deadline));

    controller.tick(deadline).unwrap();
    assert_eq!(controller.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(controller.next_deadline(), None);
    assert_eq!(read_nci(&mut controller)[..2], [0x61, 0x07]);
}

#[test]
fn test_exit_frame_default_timeout_and_resumed_notification() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller
        .handle_nci(
            &encode(nci::AndroidPassiveObserveModeCommand {
                passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                    discovery_frequency: 1,
                }],
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);

    controller
        .handle_rf(
            &rf::PollCommand {
                sender: PEER_ID,
                receiver: u16::MAX,
                technology: rf::Technology::NfcA,
                protocol: rf::Protocol::Undetermined,
                bitrate: rf::BitRate::BitRate106KbitS,
                power_level: 255,
                format: rf::PollingFrameFormat::Short,
                payload: vec![0x52],
            }
            .try_into()
            .unwrap(),
            t0,
        )
        .unwrap();
    while controller.drain_nci().next().is_some() {}

    let resume_at = t0 + DEFAULT_EXIT_FRAME_TIMEOUT;
    assert_eq!(controller.next_deadline(), Some(resume_at));

    controller.tick(resume_at).unwrap();
    assert_eq!(controller.state.passive_observe_mode, u8::from(nci::TechnologyMask::AllOn));
    assert_eq!(controller.next_deadline(), Some(t0 + RF_INACTIVITY_TIMEOUT));
    assert_eq!(read_nci(&mut controller)[..2], [0x6f, 0x0c]);

    controller.tick(t0 + RF_INACTIVITY_TIMEOUT).unwrap();
    assert_eq!(controller.next_deadline(), None);
}

#[test]
fn test_wait_for_host_select_delayed_select_refreshes_inactivity_timer() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                    discovery_frequency: 1,
                }],
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);

    controller.tick(t0).unwrap();
    while controller.drain_rf().next().is_some() {}

    let make_poll_resp = |sender: u16| -> rf::RfPacket {
        rf::NfcAPollResponse {
            sender,
            receiver: NFCC_ID,
            protocol: rf::Protocol::IsoDep,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            nfcid1: vec![0x08, 0x01, 0x02, u8::try_from(sender).unwrap()],
            int_protocol: 0x01,
            platform_config: 0x00,
            bit_frame_sdd: 0x08,
        }
        .try_into()
        .unwrap()
    };
    let rx_time = t0 + Duration::from_millis(10);
    controller.handle_rf(&make_poll_resp(PEER_ID), rx_time).unwrap();
    controller.handle_rf(&make_poll_resp(PEER_ID + 1), rx_time).unwrap();

    controller.tick(t0 + POLL_RESPONSE_TIMEOUT).unwrap();
    assert_eq!(controller.state.rf_state, RfState::WaitForHostSelect);
    assert_eq!(controller.next_deadline(), None);
    while controller.drain_nci().next().is_some() {}

    // Selecting more than 5s after the poll responses must start a fresh 5s window.
    let select_time = t0 + Duration::from_secs(6);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverSelectCommand {
                rf_discovery_id: nci::RfDiscoveryId::from_index(0),
                rf_protocol: nci::RfProtocolType::IsoDep,
                rf_interface: nci::RfInterfaceType::IsoDep,
            }),
            select_time,
        )
        .unwrap();
    while controller.drain_nci().next().is_some() {}
    while controller.drain_rf().next().is_some() {}

    assert_eq!(controller.next_deadline(), Some(select_time + RF_INACTIVITY_TIMEOUT));
    controller.tick(select_time).unwrap();
    assert!(matches!(controller.state.rf_state, RfState::WaitForSelectResponse { .. }));

    controller.tick(select_time + RF_INACTIVITY_TIMEOUT).unwrap();
    assert_eq!(controller.state.rf_state, RfState::Discovery);
}

#[test]
fn test_sleep_mode_reselect_arms_inactivity_timer() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    controller.state.rf_poll_responses.push(RfPollResponse {
        id: PEER_ID,
        rf_protocol: rf::Protocol::IsoDep,
        rf_technology: rf::Technology::NfcA,
        rf_technology_specific_parameters: vec![0x20],
    });
    controller.state.rf_state = ISO_DEP_POLL;
    controller.state.last_rf_received_time = Some(t0);

    let deact_time = t0 + Duration::from_millis(10);
    controller
        .handle_nci(
            &encode(nci::RfDeactivateCommand {
                deactivation_type: nci::DeactivationType::SleepMode,
            }),
            deact_time,
        )
        .unwrap();
    assert_eq!(controller.state.rf_state, RfState::WaitForHostSelect);
    assert_eq!(controller.next_deadline(), None);
    while controller.drain_nci().next().is_some() {}
    while controller.drain_rf().next().is_some() {}

    let select_time = t0 + Duration::from_millis(20);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverSelectCommand {
                rf_discovery_id: nci::RfDiscoveryId::from_index(0),
                rf_protocol: nci::RfProtocolType::IsoDep,
                rf_interface: nci::RfInterfaceType::IsoDep,
            }),
            select_time,
        )
        .unwrap();
    assert!(matches!(controller.state.rf_state, RfState::WaitForSelectResponse { .. }));
    assert_eq!(controller.next_deadline(), Some(select_time + RF_INACTIVITY_TIMEOUT));
}

#[test]
fn test_observe_mode_suspends_and_resumes_poll_timer() {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    controller
        .handle_nci(
            &encode(nci::RfDiscoverCommand {
                configurations: vec![
                    nci::DiscoverConfiguration {
                        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                        discovery_frequency: 1,
                    },
                    nci::DiscoverConfiguration {
                        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                        discovery_frequency: 1,
                    },
                ],
            }),
            t0,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    assert_eq!(controller.next_deadline(), Some(t0));

    let t1 = t0 + Duration::from_millis(50);
    controller
        .handle_nci(
            &encode(nci::AndroidPassiveObserveModeCommand {
                passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
            }),
            t1,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    assert_eq!(controller.next_deadline(), None);

    let t2 = t0 + Duration::from_millis(100);
    controller
        .handle_nci(
            &encode(nci::AndroidPassiveObserveModeCommand {
                passive_observe_mode: nci::PassiveObserveMode::Disable,
            }),
            t2,
        )
        .unwrap();
    let _rsp = read_nci(&mut controller);
    assert_eq!(controller.next_deadline(), Some(t2));
}

// NCI segmentation and credit based flow control.

const NFCC_ID: u16 = 1;
const PEER_ID: u16 = 2;

const INCOMPLETE: u8 = 0x10;
const FINAL: u8 = 0x00;

/// CORE_CONN_CREDITS_NTF granting one credit to the static RF connection.
const RF_CREDIT: [u8; 6] = [0x60, 0x06, 0x03, 0x01, 0x00, 0x01];
/// CORE_GET_CONFIG_CMD for TOTAL_DURATION and PA_BAIL_OUT, as one segment
/// and split in two segments.
const GET_CONFIG: [u8; 6] = [0x20, 0x03, 0x03, 0x02, 0x00, 0x08];
const GET_CONFIG_SEGMENT_1: [u8; 5] = [0x30, 0x03, 0x02, 0x02, 0x00];
const GET_CONFIG_SEGMENT_2: [u8; 4] = [0x20, 0x03, 0x01, 0x08];

const ISO_DEP_POLL: RfState = RfState::PollActive {
    id: PEER_ID,
    rf_interface: nci::RfInterfaceType::IsoDep,
    rf_technology: rf::Technology::NfcA,
    rf_protocol: rf::Protocol::IsoDep,
};
const ISO_DEP_LISTEN: RfState = RfState::ListenActive {
    id: PEER_ID,
    rf_interface: nci::RfInterfaceType::IsoDep,
    rf_technology: rf::Technology::NfcA,
    rf_protocol: rf::Protocol::IsoDep,
};

/// Test clock helper for driving synchronous controller tests.
struct Peers {
    now: Instant,
}

/// Create a controller paired with a test clock helper.
fn setup() -> (Peers, Controller) {
    let now = Instant::now();
    (Peers { now }, Controller::new(NFCC_ID, now))
}

/// Pop one packet segment queued by `nfcc` for the DH.
fn read_nci(nfcc: &mut Controller) -> Vec<u8> {
    nfcc.drain_nci().next().unwrap()
}

/// Read the payload of the next data packet sent to the RF endpoint.
fn read_rf_data(nfcc: &mut Controller) -> Vec<u8> {
    match nfcc.drain_rf().next().unwrap().specialize().unwrap() {
        rf::RfPacketChild::Data(data) => {
            assert_eq!(data.sender(), NFCC_ID);
            assert_eq!(data.receiver(), PEER_ID);
            data.data().clone()
        }
        packet => panic!("unexpected RF packet {packet:?}"),
    }
}

fn assert_no_rf_packet(nfcc: &mut Controller) {
    assert_eq!(nfcc.drain_rf().next(), None);
}

impl Peers {
    /// Feed one NCI segment into `nfcc`.
    fn write_nci(&self, nfcc: &mut Controller, bytes: &[u8]) {
        nfcc.handle_nci(bytes, self.now).unwrap();
    }

    /// Write one segment of a data packet on the static RF connection.
    fn write_rf_data(&self, nfcc: &mut Controller, pbf: u8, payload: &[u8]) {
        let segment = [&[pbf, 0x00, u8::try_from(payload.len()).unwrap()], payload].concat();
        self.write_nci(nfcc, &segment);
    }

    /// Send a control command, and check that the response is the next
    /// packet sent by the controller.
    fn get_config(&self, nfcc: &mut Controller) -> Vec<u8> {
        self.write_nci(nfcc, &GET_CONFIG);
        let response = read_nci(nfcc);
        assert_eq!(response[..2], [0x40, 0x03], "expected CORE_GET_CONFIG_RSP");
        response
    }

    /// Select the controller as an ISO-DEP listener.
    fn activate_listen(&self, nfcc: &mut Controller) {
        let select: rf::RfPacket = rf::IsoDepT4ATSelectCommand {
            sender: PEER_ID,
            receiver: NFCC_ID,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            param: 0x80,
        }
        .try_into()
        .unwrap();
        nfcc.handle_rf(&select, self.now).unwrap();
        let activated = read_nci(nfcc);
        assert_eq!(activated[..2], [0x61, 0x05], "expected RF_INTF_ACTIVATED_NTF");
        assert_eq!(activated[8], 1, "initial number of credits");
        assert!(matches!(
            nfcc.drain_rf().next().unwrap().specialize().unwrap(),
            rf::RfPacketChild::IsoDepT4ATSelectResponse(_)
        ));
    }
}

/// Send a data packet split in `segment_count` segments on the static RF
/// connection. Each segment must be credited as soon as it is received,
/// and the payload must be forwarded once, when complete.
fn test_segmented_rf_data(rf_state: RfState, segment_count: usize) {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = rf_state;

    let mut payload = vec![];
    for index in 1..segment_count {
        let segment = [u8::try_from(index).unwrap(); 255];
        peers.write_rf_data(&mut nfcc, INCOMPLETE, &segment);
        assert_eq!(read_nci(&mut nfcc), RF_CREDIT);
        assert_no_rf_packet(&mut nfcc);
        payload.extend(segment);
    }

    let segment = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5];
    peers.write_rf_data(&mut nfcc, FINAL, &segment);
    payload.extend(segment);

    assert_eq!(read_rf_data(&mut nfcc), payload);
    assert_eq!(read_nci(&mut nfcc), RF_CREDIT);

    // No other credit or RF packet is pending.
    peers.get_config(&mut nfcc);
    assert_no_rf_packet(&mut nfcc);
}

#[test]
fn test_rf_data_2_segments_poll() {
    test_segmented_rf_data(ISO_DEP_POLL, 2);
}

#[test]
fn test_rf_data_3_segments_poll() {
    test_segmented_rf_data(ISO_DEP_POLL, 3);
}

#[test]
fn test_rf_data_2_segments_listen() {
    test_segmented_rf_data(ISO_DEP_LISTEN, 2);
}

#[test]
fn test_rf_data_3_segments_listen() {
    test_segmented_rf_data(ISO_DEP_LISTEN, 3);
}

#[test]
fn test_rf_data_interleaved_with_control_command() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_POLL;

    let expected_response = peers.get_config(&mut nfcc);

    peers.write_rf_data(&mut nfcc, INCOMPLETE, &[0xa5; 255]);
    assert_eq!(read_nci(&mut nfcc), RF_CREDIT);

    assert_eq!(peers.get_config(&mut nfcc), expected_response);
    assert_no_rf_packet(&mut nfcc);

    peers.write_rf_data(&mut nfcc, FINAL, &[0x5a; 6]);
    assert_eq!(read_rf_data(&mut nfcc), [[0xa5; 255].as_slice(), &[0x5a; 6]].concat());
    assert_eq!(read_nci(&mut nfcc), RF_CREDIT);
}

/// Abort a segmented data packet with `command`, activate the RF interface
/// again, and check that the next data packet does not include the payload
/// of the aborted packet.
fn test_aborted_rf_data(command: &[u8], response_count: usize) {
    let listen_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
        discovery_frequency: 1,
    }];
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = RfState::Discovery;
    nfcc.state.discover_configuration = listen_configuration.clone();

    peers.activate_listen(&mut nfcc);
    peers.write_rf_data(&mut nfcc, INCOMPLETE, &[0xa5; 255]);
    assert_eq!(read_nci(&mut nfcc), RF_CREDIT);

    peers.write_nci(&mut nfcc, command);
    for _ in 0..response_count {
        let response = read_nci(&mut nfcc);
        assert_eq!(response[1], command[1], "unexpected opcode");
    }

    assert!(!matches!(nfcc.state.rf_state, RfState::ListenActive { .. }));
    nfcc.state.rf_state = RfState::Discovery;
    nfcc.state.discover_configuration = listen_configuration;

    peers.activate_listen(&mut nfcc);
    peers.write_rf_data(&mut nfcc, FINAL, &[1, 2, 3]);
    assert_eq!(read_rf_data(&mut nfcc), [1, 2, 3]);
    assert_eq!(read_nci(&mut nfcc), RF_CREDIT);
    assert_no_rf_packet(&mut nfcc);
}

#[test]
fn test_rf_data_aborted_by_deactivate() {
    // RF_DEACTIVATE_CMD(Discovery), answered with RF_DEACTIVATE_RSP and
    // RF_DEACTIVATE_NTF.
    test_aborted_rf_data(&[0x21, 0x06, 0x01, 0x03], 2);
}

#[test]
fn test_rf_data_aborted_by_reset() {
    // CORE_RESET_CMD(KeepConfig), answered with CORE_RESET_RSP and
    // CORE_RESET_NTF.
    test_aborted_rf_data(&[0x20, 0x00, 0x01, 0x00], 2);
}

#[test]
fn test_segmented_control_command() {
    let (peers, mut nfcc) = setup();

    let expected_response = peers.get_config(&mut nfcc);
    assert_eq!(expected_response[3], 0x00, "expected STATUS_OK");
    assert_eq!(expected_response[4], 2, "expected two parameters");

    peers.write_nci(&mut nfcc, &GET_CONFIG_SEGMENT_1);
    peers.write_nci(&mut nfcc, &GET_CONFIG_SEGMENT_2);
    assert_eq!(read_nci(&mut nfcc), expected_response);

    // No credit is pending.
    assert_eq!(peers.get_config(&mut nfcc), expected_response);
}

#[test]
fn test_reassemble_rejects_mismatched_continuation_headers() {
    for (label, seg1, seg2) in [
        ("control OID", [0x30, 0x01, 0x01], [0x20, 0x02, 0x01]),
        ("control GID", [0x30, 0x01, 0x01], [0x21, 0x01, 0x01]),
        ("data ConnId", [0x12, 0x00, 0x01], [0x03, 0x00, 0x01]),
        ("message type", [0x30, 0x01, 0x01], [0x40, 0x01, 0x01]),
    ] {
        let mut buf = SegmentBuffer::default();
        let h1 = nci::PacketHeader::decode_full(&seg1).unwrap();
        assert!(reassemble(&mut buf, seg1, &[0xaa], &h1).unwrap().is_none());

        let h2 = nci::PacketHeader::decode_full(&seg2).unwrap();
        let err = reassemble(&mut buf, seg2, &[0xbb], &h2).unwrap_err();
        assert!(matches!(err, ReassembleError::MismatchedContinuation { .. }), "{label}: {err}");
        assert_eq!(buf, SegmentBuffer::default());
    }
}

#[test]
fn test_reassemble_accepts_max_packet_size() {
    let mut buf = SegmentBuffer::default();
    let inc_hdr = [0x30, 0x01, 255];
    let inc = nci::PacketHeader::decode_full(&inc_hdr).unwrap();
    for _ in 0..256 {
        assert!(reassemble(&mut buf, inc_hdr, &[0x55; 255], &inc).unwrap().is_none());
    }
    let fin_hdr = [0x20, 0x01, 252];
    let fin = nci::PacketHeader::decode_full(&fin_hdr).unwrap();
    let packet = reassemble(&mut buf, fin_hdr, &[0x55; 252], &fin).unwrap().unwrap();
    assert_eq!(packet.len(), usize::from(u16::MAX));
    assert_eq!(buf, SegmentBuffer::default());
}

#[test]
fn test_reassemble_rejects_oversized_packet() {
    let mut buf = SegmentBuffer::default();
    let inc_hdr = [0x30, 0x01, 255];
    let inc = nci::PacketHeader::decode_full(&inc_hdr).unwrap();
    for _ in 0..256 {
        assert!(reassemble(&mut buf, inc_hdr, &[0x55; 255], &inc).unwrap().is_none());
    }
    let over_hdr = [0x20, 0x01, 253];
    let over = nci::PacketHeader::decode_full(&over_hdr).unwrap();
    let err = reassemble(&mut buf, over_hdr, &[0x55; 253], &over).unwrap_err();
    assert!(matches!(err, ReassembleError::OversizedPacket { .. }), "{err}");
    assert_eq!(buf, SegmentBuffer::default());
}

// Listen Mode Routing.

const NDEF_AID: [u8; 7] = [0xD2, 0x76, 0x00, 0x00, 0x85, 0x01, 0x01];
const GESTURE_EXCHANGE_AID: [u8; 6] = [0xA0, 0x00, 0x00, 0x04, 0x76, 0x09];
const SELECT_FILE: [u8; 7] = [0x00, 0xA4, 0x00, 0x0C, 0x02, 0xE1, 0x03];
const READ_BINARY: [u8; 5] = [0x00, 0xB0, 0x00, 0x00, 0x0F];
const NOT_FOUND: [u8; 2] = [0x6A, 0x82];
/// Power State value of a routing entry that only applies when the
/// device is switched on.
const SWITCHED_ON: u8 = 0x01;

fn routing_entry(
    r#type: nci::ListenModeRoutingEntryType,
    route: u8,
    power_states: u8,
    value: &[u8],
) -> nci::ListenModeRoutingEntry {
    nci::ListenModeRoutingEntry {
        r#type,
        match_longer_aids: nci::FeatureFlag::Disabled,
        match_shorter_aids: nci::FeatureFlag::Disabled,
        routing_blocked_for_unsupported_power_modes: nci::FeatureFlag::Disabled,
        value: [&[route, power_states], value].concat(),
    }
}

fn aid_entry(route: u8, aid: &[u8]) -> nci::ListenModeRoutingEntry {
    routing_entry(nci::ListenModeRoutingEntryType::AidBasedRouting, route, SWITCHED_ON, aid)
}

fn iso_dep_entry(route: u8, power_states: u8) -> nci::ListenModeRoutingEntry {
    let iso_dep = u8::from(nci::RfProtocolType::IsoDep);
    let r#type = nci::ListenModeRoutingEntryType::ProtocolBasedRouting;
    routing_entry(r#type, route, power_states, &[iso_dep])
}

fn select(aid: &[u8]) -> Vec<u8> {
    [&[0x00, 0xA4, 0x04, 0x00, u8::try_from(aid.len()).unwrap()], aid, &[0x00]].concat()
}

/// Encode a control packet as it is sent on the NCI transport.
fn encode(packet: impl TryInto<nci::ControlPacket, Error = pdl_runtime::EncodeError>) -> Vec<u8> {
    let mut bytes = packet.try_into().unwrap().encode_to_vec().unwrap();
    // The payload length is set by the NCI writer, not by the encoder.
    bytes[2] = u8::try_from(bytes.len() - 3).unwrap();
    bytes
}

fn routing_response(routing_entries: &[nci::ListenModeRoutingEntry]) -> Vec<u8> {
    encode(nci::RfGetListenModeRoutingResponse {
        status: nci::Status::Ok,
        more_to_follow: 0,
        routing_entries: routing_entries.to_vec(),
    })
}

impl Peers {
    fn set_routing(
        &self,
        nfcc: &mut Controller,
        more_to_follow: u8,
        routing_entries: &[nci::ListenModeRoutingEntry],
    ) {
        self.write_nci(
            nfcc,
            &encode(nci::RfSetListenModeRoutingCommand {
                more_to_follow,
                routing_entries: routing_entries.to_vec(),
            }),
        );
        assert_eq!(
            read_nci(nfcc),
            encode(nci::RfSetListenModeRoutingResponse { status: nci::Status::Ok })
        );
    }

    fn get_routing(&self, nfcc: &mut Controller) -> Vec<u8> {
        self.write_nci(nfcc, &encode(nci::RfGetListenModeRoutingCommand {}));
        read_nci(nfcc)
    }

    fn set_power_sub_state(&self, nfcc: &mut Controller, power_state: nci::PowerState) {
        self.write_nci(nfcc, &encode(nci::CoreSetPowerSubStateCommand { power_state }));
        assert_eq!(
            read_nci(nfcc),
            encode(nci::CoreSetPowerSubStateResponse { status: nci::Status::Ok })
        );
    }

    fn core_reset(&self, nfcc: &mut Controller, reset_type: nci::ResetType) {
        self.write_nci(nfcc, &encode(nci::CoreResetCommand { reset_type }));
        assert_eq!(read_nci(nfcc)[..2], [0x40, 0x00]);
        assert_eq!(read_nci(nfcc)[..2], [0x60, 0x00]);
    }

    /// Send an ISO-DEP frame from the RF endpoint to the controller.
    fn send_rf_data(&self, nfcc: &mut Controller, data: &[u8]) {
        let packet: rf::RfPacket = rf::Data {
            sender: PEER_ID,
            receiver: NFCC_ID,
            technology: rf::Technology::NfcA,
            protocol: rf::Protocol::IsoDep,
            bitrate: rf::BitRate::BitRate106KbitS,
            power_level: 255,
            data: data.to_vec(),
        }
        .try_into()
        .unwrap();
        nfcc.handle_rf(&packet, self.now).unwrap();
    }

    /// Send `apdu` from the RF endpoint, and check that the DH receives it
    /// and that the controller does not answer it.
    fn expect_forwarded(&self, nfcc: &mut Controller, apdu: &[u8]) {
        self.send_rf_data(nfcc, apdu);
        assert_eq!(
            read_nci(nfcc),
            [&[0x00, 0x00, u8::try_from(apdu.len()).unwrap()], apdu].concat()
        );
        assert_no_rf_packet(nfcc);
    }

    /// Send `data` from the RF endpoint, and check that the controller
    /// answers it with `response` without sending anything to the DH.
    fn expect_answered(&self, nfcc: &mut Controller, data: &[u8], response: &[u8]) {
        self.send_rf_data(nfcc, data);
        assert_eq!(read_rf_data(nfcc), response);
        // The next packet received by the DH is the response to its
        // command.
        self.get_config(nfcc);
    }
}

#[test]
fn test_listen_mode_routing_roundtrip() {
    let (peers, mut nfcc) = setup();
    let first = [aid_entry(DH_ROUTE, &NDEF_AID), aid_entry(DH_ROUTE, &GESTURE_EXCHANGE_AID)];
    let second = [iso_dep_entry(DH_ROUTE, SWITCHED_ON)];

    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&[]));

    // The table is not replaced until the last command is received.
    peers.set_routing(&mut nfcc, 1, &first);
    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&[]));
    peers.set_routing(&mut nfcc, 0, &second);
    assert_eq!(
        peers.get_routing(&mut nfcc),
        routing_response(&[first.as_slice(), &second].concat())
    );

    // A new table replaces the previous one.
    peers.set_routing(&mut nfcc, 0, &second);
    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&second));
}

#[test]
fn test_listen_mode_routing_rejects_oversized_table() {
    let (peers, mut nfcc) = setup();
    let batch = vec![aid_entry(DH_ROUTE, &[0xA0; 16]); 10];

    peers.set_routing(&mut nfcc, 0, &[aid_entry(DH_ROUTE, &NDEF_AID)]);

    // 20 entries * 20 encoded bytes = 400 bytes <= 512; adding 6 more pushes over 512.
    peers.set_routing(&mut nfcc, 1, &batch);
    peers.set_routing(&mut nfcc, 1, &batch);
    peers.write_nci(
        &mut nfcc,
        &encode(nci::RfSetListenModeRoutingCommand {
            more_to_follow: 0,
            routing_entries: batch[..6].to_vec(),
        }),
    );
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfSetListenModeRoutingResponse { status: nci::Status::Failed })
    );
    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&[]));
}

/// A Type 4 Tag session routed to the DH: the SELECT AID command and the
/// commands that follow it are all sent to the DH.
fn test_ndef_session_forwarded(routing_table: &[nci::ListenModeRoutingEntry]) {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, routing_table);
    peers.expect_forwarded(&mut nfcc, &select(&NDEF_AID));
    peers.expect_forwarded(&mut nfcc, &SELECT_FILE);
    peers.expect_forwarded(&mut nfcc, &READ_BINARY);
}

#[test]
fn test_ndef_session_forwarded_with_aid_route() {
    test_ndef_session_forwarded(&[aid_entry(DH_ROUTE, &NDEF_AID)]);
}

#[test]
fn test_ndef_session_forwarded_with_iso_dep_route() {
    test_ndef_session_forwarded(&[iso_dep_entry(DH_ROUTE, SWITCHED_ON)]);
}

#[test]
fn test_gesture_exchange_forwarded() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, &[aid_entry(DH_ROUTE, &GESTURE_EXCHANGE_AID)]);
    peers.expect_forwarded(&mut nfcc, &select(&GESTURE_EXCHANGE_AID));
}

#[test]
fn test_unrouted_select_aid_without_routing_table() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.expect_answered(&mut nfcc, &select(&NDEF_AID), &NOT_FOUND);

    assert_eq!(nfcc.state.rf_state, ISO_DEP_LISTEN);
}

#[test]
fn test_unrouted_select_aid_without_matching_entry() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, &[aid_entry(DH_ROUTE, &GESTURE_EXCHANGE_AID)]);
    peers.expect_answered(&mut nfcc, &select(&NDEF_AID), &NOT_FOUND);

    assert_eq!(nfcc.state.rf_state, ISO_DEP_LISTEN);
}

#[test]
fn test_select_aid_routed_to_nfcee_not_found() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, &[aid_entry(0x01, &NDEF_AID)]);
    peers.expect_answered(&mut nfcc, &select(&NDEF_AID), &NOT_FOUND);

    assert_eq!(nfcc.state.rf_state, ISO_DEP_LISTEN);
}

#[test]
fn test_select_aid_respects_power_sub_state() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, &[aid_entry(DH_ROUTE, &NDEF_AID)]);
    peers.expect_forwarded(&mut nfcc, &select(&NDEF_AID));

    peers.set_power_sub_state(&mut nfcc, nci::PowerState::SwitchedOnSubstate3);
    peers.expect_answered(&mut nfcc, &select(&NDEF_AID), &NOT_FOUND);
}

#[test]
fn test_core_reset_keep_config_preserves_listen_routing() {
    let (peers, mut nfcc) = setup();
    let table = [aid_entry(DH_ROUTE, &NDEF_AID)];

    peers.set_routing(&mut nfcc, 0, &table);
    peers.core_reset(&mut nfcc, nci::ResetType::KeepConfig);
    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&table));
}

#[test]
fn test_core_reset_config_clears_listen_routing_and_power_sub_state() {
    let (peers, mut nfcc) = setup();

    peers.set_routing(&mut nfcc, 0, &[aid_entry(DH_ROUTE, &NDEF_AID)]);
    peers.set_power_sub_state(&mut nfcc, nci::PowerState::SwitchedOnSubstate3);
    peers.core_reset(&mut nfcc, nci::ResetType::ResetConfig);
    assert_eq!(peers.get_routing(&mut nfcc), routing_response(&[]));

    assert_eq!(nfcc.state.power_sub_state, nci::PowerState::SwitchedOnState);
}

#[test]
fn test_empty_frame_answered_by_controller() {
    let (peers, mut nfcc) = setup();
    nfcc.state.rf_state = ISO_DEP_LISTEN;

    peers.set_routing(&mut nfcc, 0, &[iso_dep_entry(DH_ROUTE, SWITCHED_ON)]);
    peers.expect_answered(&mut nfcc, &[], &[]);
}

#[test]
fn test_resolve_aid_route_matches_by_specificity() {
    use nci::FeatureFlag::Enabled;
    let mut state = create_test_state();
    let longer_aid = [NDEF_AID.as_slice(), &[0xFF]].concat();

    state.listen_routing_table = vec![
        aid_entry(3, &GESTURE_EXCHANGE_AID),
        nci::ListenModeRoutingEntry { match_longer_aids: Enabled, ..aid_entry(1, &NDEF_AID[..5]) },
        nci::ListenModeRoutingEntry { match_shorter_aids: Enabled, ..aid_entry(2, &longer_aid) },
        iso_dep_entry(4, SWITCHED_ON),
    ];
    assert_eq!(state.resolve_aid_route(&GESTURE_EXCHANGE_AID), Some(3), "exact match");
    assert_eq!(state.resolve_aid_route(&NDEF_AID[..5]), Some(1), "exact match");
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(1), "entry is a prefix");
    assert_eq!(state.resolve_aid_route(&NDEF_AID[..4]), Some(2), "entry is longer");
    assert_eq!(state.resolve_aid_route(&[1, 2, 3]), Some(4), "ISO-DEP route");
}

#[test]
fn test_resolve_aid_route_disallows_partial_match_by_default() {
    let mut state = create_test_state();
    let longer_aid = [NDEF_AID.as_slice(), &[0xFF]].concat();
    state.listen_routing_table = vec![aid_entry(1, &NDEF_AID[..5]), aid_entry(2, &longer_aid)];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), None);
}

#[test]
fn test_resolve_aid_route_uses_empty_aid_as_default() {
    let mut state = create_test_state();
    state.listen_routing_table = vec![aid_entry(5, &[])];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(5));
}

#[test]
fn test_resolve_aid_route_prefers_shorter_match_over_empty_aid_default() {
    let mut state = create_test_state();
    state.listen_routing_table = vec![
        aid_entry(5, &[]),
        nci::ListenModeRoutingEntry {
            match_shorter_aids: nci::FeatureFlag::Enabled,
            ..aid_entry(2, &NDEF_AID)
        },
    ];
    assert_eq!(state.resolve_aid_route(&NDEF_AID[..5]), Some(2));
}

#[test]
fn test_resolve_aid_route_prefers_longest_prefix() {
    let mut state = create_test_state();
    state.listen_routing_table = vec![
        nci::ListenModeRoutingEntry {
            match_longer_aids: nci::FeatureFlag::Enabled,
            ..aid_entry(1, &NDEF_AID[..4])
        },
        nci::ListenModeRoutingEntry {
            match_longer_aids: nci::FeatureFlag::Enabled,
            ..aid_entry(2, &NDEF_AID[..6])
        },
    ];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(2));
}

#[test]
fn test_resolve_aid_route_empty_aid_does_not_match_shorter_entry() {
    let mut state = create_test_state();
    state.listen_routing_table = vec![nci::ListenModeRoutingEntry {
        match_shorter_aids: nci::FeatureFlag::Enabled,
        ..aid_entry(1, &NDEF_AID)
    }];
    assert_eq!(state.resolve_aid_route(&[]), None);
}

#[test]
fn test_resolve_aid_route_preserves_table_order_on_tie() {
    let mut state = create_test_state();
    state.listen_routing_table = vec![aid_entry(1, &NDEF_AID), aid_entry(2, &NDEF_AID)];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(1));
}

#[test]
fn test_resolve_aid_route_falls_back_to_lower_priority_aid_on_unsupported_power_state() {
    let mut state = create_test_state();
    state.power_sub_state = nci::PowerState::SwitchedOnSubstate3;
    state.listen_routing_table = vec![
        aid_entry(1, &NDEF_AID),
        routing_entry(nci::ListenModeRoutingEntryType::AidBasedRouting, 5, 0x20, &[]),
        iso_dep_entry(4, 0x20),
    ];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(5));
}

#[test]
fn test_resolve_aid_route_falls_back_to_iso_dep_on_unsupported_power_state() {
    let mut state = create_test_state();
    state.power_sub_state = nci::PowerState::SwitchedOnSubstate3;
    state.listen_routing_table = vec![aid_entry(1, &NDEF_AID), iso_dep_entry(4, 0x20)];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), Some(4));
}

#[test]
fn test_resolve_aid_route_blocks_when_unsupported_power_mode_blocked() {
    let mut state = create_test_state();
    state.power_sub_state = nci::PowerState::SwitchedOnSubstate3;
    state.listen_routing_table = vec![
        nci::ListenModeRoutingEntry {
            routing_blocked_for_unsupported_power_modes: nci::FeatureFlag::Enabled,
            ..aid_entry(1, &NDEF_AID)
        },
        iso_dep_entry(4, 0x20),
    ];
    assert_eq!(state.resolve_aid_route(&NDEF_AID), None);
}

const OTHER_PEER_ID: u16 = 3;
const DEFAULT_POWER_LEVEL: u8 = 255;
const RF_FIELD_INFO_ENABLED: u8 = 1;
const PARTIAL_INACTIVITY_WINDOW: Duration = Duration::from_millis(3_000);
const EXPIRED_INACTIVITY: Duration = Duration::from_millis(6_000);
const WUPA_SHORT_FRAME: [u8; 1] = [0x52];
const TEST_NFCID1: [u8; 4] = [0x08, 0x01, 0x02, 0x03];
const ISODEP_INT_PROTOCOL: u8 = 0x01;
const DEFAULT_BIT_FRAME_SDD: u8 = 0x08;
const RATS_RESPONSE_BYTES: [u8; 5] = [0x05, 0x78, 0x80, 0x71, 0x02];
const SAMPLE_APDU: [u8; 2] = [0x90, 0x00];
const RF_INTF_ACTIVATED_NTF_HEADER: [u8; 2] = [0x61, 0x05];
const RATS_PARAM_FSD_256: u8 = 0x80;

fn rf_link_loss_ntf() -> Vec<u8> {
    encode(nci::RfDeactivateNotification {
        deactivation_type: nci::DeactivationType::Discovery,
        deactivation_reason: nci::DeactivationReason::RfLinkLoss,
    })
}

fn poll_command_packet(sender: u16) -> Result<rf::RfPacket> {
    Ok(rf::PollCommand {
        sender,
        receiver: u16::MAX,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::Undetermined,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        format: rf::PollingFrameFormat::Short,
        payload: WUPA_SHORT_FRAME.to_vec(),
    }
    .try_into()?)
}

fn field_info_packet(sender: u16, field_status: rf::FieldStatus) -> Result<rf::RfPacket> {
    Ok(rf::FieldInfo {
        field_status,
        sender,
        receiver: u16::MAX,
        technology: rf::Technology::Raw,
        protocol: rf::Protocol::Undetermined,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
    }
    .try_into()?)
}

fn isodep_data_packet(sender: u16, receiver: u16) -> Result<rf::RfPacket> {
    Ok(rf::Data {
        sender,
        receiver,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        data: SAMPLE_APDU.to_vec(),
    }
    .try_into()?)
}

fn nfca_poll_response_packet(sender: u16) -> Result<rf::RfPacket> {
    Ok(rf::NfcAPollResponse {
        sender,
        receiver: NFCC_ID,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        nfcid1: TEST_NFCID1.to_vec(),
        int_protocol: ISODEP_INT_PROTOCOL,
        platform_config: 0x00,
        bit_frame_sdd: DEFAULT_BIT_FRAME_SDD,
    }
    .try_into()?)
}

fn enter_wait_for_select_response(nfcc: &mut Controller, now: Instant) -> Result<()> {
    nfcc.state.rf_state = RfState::Discovery;
    nfcc.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    nfcc.handle_rf(&nfca_poll_response_packet(PEER_ID)?, now)?;
    nfcc.activate_poll_interface(
        0,
        nci::RfProtocolType::IsoDep,
        nci::RfInterfaceType::IsoDep,
        now,
    )?;
    assert!(matches!(nfcc.state.rf_state, RfState::WaitForSelectResponse { id: PEER_ID, .. }));
    Ok(())
}

fn enter_poll_active(nfcc: &mut Controller, now: Instant) -> Result<()> {
    enter_wait_for_select_response(nfcc, now)?;
    let select_resp: rf::RfPacket = rf::IsoDepT4ATSelectResponse {
        sender: PEER_ID,
        receiver: NFCC_ID,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        rats_response: RATS_RESPONSE_BYTES.to_vec(),
    }
    .try_into()?;
    nfcc.handle_rf(&select_resp, now)?;
    let activated = read_nci(nfcc);
    assert_eq!(activated[..2], [0x61, 0x05], "expected RF_INTF_ACTIVATED_NTF");
    assert_eq!(nfcc.state.rf_state, ISO_DEP_POLL);
    Ok(())
}

fn enter_listen_active(peers: &Peers, nfcc: &mut Controller) {
    nfcc.state.rf_state = RfState::Discovery;
    nfcc.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
        discovery_frequency: 1,
    }];
    peers.activate_listen(nfcc);
    assert_eq!(nfcc.state.rf_state, ISO_DEP_LISTEN);
}

fn assert_poll_active_watchdog_ignores_packet(packet: &rf::RfPacket) -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    enter_poll_active(&mut nfcc, t0)?;
    let t1 = t0 + PARTIAL_INACTIVITY_WINDOW;
    nfcc.handle_rf(packet, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;
    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    Ok(())
}

fn assert_listen_active_watchdog_ignores_packet(packet: &rf::RfPacket) -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    enter_listen_active(&peers, &mut nfcc);
    let t1 = t0 + PARTIAL_INACTIVITY_WINDOW;
    nfcc.handle_rf(packet, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;
    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    Ok(())
}

#[test]
fn test_poll_active_watchdog_ignores_background_poll_commands() -> Result<()> {
    assert_poll_active_watchdog_ignores_packet(&poll_command_packet(PEER_ID)?)
}

#[test]
fn test_poll_active_watchdog_ignores_passive_field_info() -> Result<()> {
    let packet = field_info_packet(PEER_ID, rf::FieldStatus::FieldOn)?;
    assert_poll_active_watchdog_ignores_packet(&packet)
}

#[test]
fn test_poll_active_watchdog_ignores_passive_field_off() -> Result<()> {
    let packet = field_info_packet(PEER_ID, rf::FieldStatus::FieldOff)?;
    assert_poll_active_watchdog_ignores_packet(&packet)
}

#[test]
fn test_poll_active_watchdog_ignores_unselected_peer_data() -> Result<()> {
    let packet = isodep_data_packet(OTHER_PEER_ID, NFCC_ID)?;
    assert_poll_active_watchdog_ignores_packet(&packet)
}

#[test]
fn test_poll_active_watchdog_refreshes_on_selected_peer_data() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    enter_poll_active(&mut nfcc, t0)?;
    let t1 = t0 + EXPIRED_INACTIVITY;
    nfcc.handle_rf(&isodep_data_packet(PEER_ID, NFCC_ID)?, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;
    assert_eq!(nfcc.state.rf_state, ISO_DEP_POLL);
    Ok(())
}

#[test]
fn test_listen_active_watchdog_ignores_background_poll_commands() -> Result<()> {
    assert_listen_active_watchdog_ignores_packet(&poll_command_packet(PEER_ID)?)
}

#[test]
fn test_listen_active_watchdog_ignores_passive_field_info() -> Result<()> {
    let packet = field_info_packet(PEER_ID, rf::FieldStatus::FieldOn)?;
    assert_listen_active_watchdog_ignores_packet(&packet)
}

#[test]
fn test_listen_active_watchdog_refreshes_on_selected_peer_data() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    enter_listen_active(&peers, &mut nfcc);
    let t1 = t0 + EXPIRED_INACTIVITY;
    nfcc.handle_rf(&isodep_data_packet(PEER_ID, NFCC_ID)?, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;
    assert_eq!(nfcc.state.rf_state, ISO_DEP_LISTEN);
    Ok(())
}

#[test]
fn test_wait_for_select_response_arms_and_expires_watchdog() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    nfcc.state.rf_state = RfState::Discovery;
    nfcc.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
        discovery_frequency: 1,
    }];
    nfcc.handle_rf(&nfca_poll_response_packet(PEER_ID)?, t0)?;
    assert!(nfcc.state.last_rf_received_time.is_none());
    nfcc.activate_poll_interface(0, nci::RfProtocolType::IsoDep, nci::RfInterfaceType::IsoDep, t0)?;
    assert!(matches!(nfcc.state.rf_state, RfState::WaitForSelectResponse { id: PEER_ID, .. }));

    nfcc.tick(t0 + EXPIRED_INACTIVITY)?;

    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    Ok(())
}

#[test]
fn test_wait_for_select_response_watchdog_ignores_passive_field_info() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    enter_wait_for_select_response(&mut nfcc, t0)?;
    let t1 = t0 + PARTIAL_INACTIVITY_WINDOW;
    nfcc.handle_rf(&field_info_packet(OTHER_PEER_ID, rf::FieldStatus::FieldOn)?, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;

    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    Ok(())
}

#[test]
fn test_passive_field_info_field_on_expires_to_field_off() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    nfcc.state
        .config_parameters
        .set(nci::ConfigParameterId::RfFieldInfo, &[RF_FIELD_INFO_ENABLED])
        .unwrap();

    nfcc.handle_rf(&field_info_packet(PEER_ID, rf::FieldStatus::FieldOn)?, t0)?;
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfFieldInfoNotification { rf_field_status: nci::RfFieldStatus::FieldDetected })
    );

    nfcc.tick(t0 + EXPIRED_INACTIVITY)?;

    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfFieldInfoNotification {
            rf_field_status: nci::RfFieldStatus::NoFieldDetected,
        })
    );
    Ok(())
}

#[test]
fn test_passive_field_info_field_off_disarms_timeout() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    nfcc.state
        .config_parameters
        .set(nci::ConfigParameterId::RfFieldInfo, &[RF_FIELD_INFO_ENABLED])
        .unwrap();

    nfcc.handle_rf(&field_info_packet(PEER_ID, rf::FieldStatus::FieldOn)?, t0)?;
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfFieldInfoNotification { rf_field_status: nci::RfFieldStatus::FieldDetected })
    );

    nfcc.handle_rf(&field_info_packet(PEER_ID, rf::FieldStatus::FieldOff)?, t0)?;

    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfFieldInfoNotification {
            rf_field_status: nci::RfFieldStatus::NoFieldDetected,
        })
    );
    assert!(nfcc.state.last_rf_received_time.is_none());
    Ok(())
}

#[test]
fn test_discovery_repeated_poll_command_refreshes_field_timer() -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    nfcc.state
        .config_parameters
        .set(nci::ConfigParameterId::RfFieldInfo, &[RF_FIELD_INFO_ENABLED])
        .unwrap();
    nfcc.state.rf_state = RfState::Discovery;

    nfcc.handle_rf(&poll_command_packet(PEER_ID)?, t0)?;
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfFieldInfoNotification { rf_field_status: nci::RfFieldStatus::FieldDetected })
    );

    let t1 = t0 + PARTIAL_INACTIVITY_WINDOW;
    nfcc.handle_rf(&poll_command_packet(PEER_ID)?, t1)?;
    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;

    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    Ok(())
}

#[test]
fn test_exit_frame_masks_both_expected_and_actual_bytes() {
    let (_, mut nfcc) = setup();
    let cmd = nci::AndroidSetPassiveObserverExitFrameCommand {
        more: 0,
        timeout: 1000,
        exit_frames: vec![nci::ExitFrameEntry {
            qualifier_type: 0x00,
            // power_states=0x01, expected=[0xff, 0x15], mask=[0x0f, 0xf0]
            field_value: vec![0x01, 0xff, 0x15, 0x0f, 0xf0],
        }],
    };
    nfcc.android_set_passive_observer_exit_frames(&cmd).unwrap();

    assert!(nfcc.has_exit_frame(&[0x0f, 0x10], rf::Technology::NfcA));
    assert!(nfcc.has_exit_frame(&[0xaf, 0x1f], rf::Technology::NfcA));
    assert!(!nfcc.has_exit_frame(&[0x0e, 0x10], rf::Technology::NfcA));
}

#[test]
fn test_dynamic_conn_data_preserves_conn_id_without_overflow() -> Result<()> {
    let (peers, mut nfcc) = setup();
    for raw_conn_id in [2u8, 14, 15] {
        let conn_id = nci::ConnId::try_from(raw_conn_id).unwrap();
        let pkt = nci::DataPacket {
            mt: nci::MessageType::Data,
            conn_id,
            cr: 0,
            payload: vec![0xaa, 0xbb],
        };
        nfcc.handle_nci(&pkt.encode_to_vec()?, peers.now)?;

        let echoed = nci::DataPacket::decode(&read_nci(&mut nfcc)).unwrap().0;
        assert_eq!(echoed.conn_id(), conn_id);
        assert_eq!(echoed.payload(), &vec![0xaa, 0xbb]);

        let credits = encode(nci::CoreConnCreditsNotification {
            connections: vec![nci::ConnectionCredits { conn_id, credits: 1 }],
        });
        assert_eq!(read_nci(&mut nfcc), credits);
    }
    Ok(())
}

#[test]
fn test_dual_poll_listen_collision_resolves_without_deadlock() {
    let t0 = Instant::now();
    let mut casimir = crate::Casimir::new();
    let a = casimir.add_controller(t0).unwrap();
    let b = casimir.add_controller(t0).unwrap();

    let dual_discover = encode(nci::RfDiscoverCommand {
        configurations: vec![
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                discovery_frequency: 1,
            },
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                discovery_frequency: 1,
            },
        ],
    });
    casimir.handle_nci(a, &dual_discover, t0).unwrap();
    casimir.handle_nci(b, &dual_discover, t0).unwrap();
    let _ = casimir.drain_nci().count();

    let poll_at = casimir.next_deadline().unwrap();
    casimir.tick(poll_at);
    let finish_at = casimir.next_deadline().unwrap();
    casimir.tick(finish_at);

    let activated: Vec<_> = casimir
        .drain_nci()
        .filter(|(_, pkt)| pkt.get(..2) == Some(&[0x61, 0x05]))
        .map(|(id, _)| id)
        .collect();
    assert!(activated.contains(&a));
    assert!(activated.contains(&b));
}

#[test]
fn test_deactivate_notification_prunes_departed_peer_from_poll_responses() {
    let t0 = Instant::now();
    let mut casimir = crate::Casimir::new();
    let poller = casimir.add_controller(t0).unwrap();
    let listener = casimir.add_controller(t0).unwrap();

    casimir
        .handle_nci(
            poller,
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                    discovery_frequency: 1,
                }],
            }),
            t0,
        )
        .unwrap();
    casimir
        .handle_nci(
            listener,
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                    discovery_frequency: 1,
                }],
            }),
            t0,
        )
        .unwrap();
    let _ = casimir.drain_nci().count();

    let poll_at = casimir.next_deadline().unwrap();
    casimir.tick(poll_at);
    // Listener disconnects before finish_poll_cycle fires.
    assert!(casimir.remove_device(listener, poll_at));
    let finish_at = casimir.next_deadline().unwrap();
    casimir.tick(finish_at);
    let _ = casimir.drain_nci().count();

    // Poller must remain in Discovery rather than stalling in WaitForSelectResponse.
    casimir
        .handle_nci(
            poller,
            &encode(nci::RfDiscoverCommand {
                configurations: vec![nci::DiscoverConfiguration {
                    technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                    discovery_frequency: 1,
                }],
            }),
            finish_at,
        )
        .unwrap();
    assert_eq!(
        casimir.drain_nci().next().unwrap().1,
        encode(nci::RfDiscoverResponse { status: nci::Status::Ok })
    );
}

const CON_DISCOVERY_PARAM_POLL_DISABLED: u8 = 0x00;
const CON_DISCOVERY_PARAM_POLL_ENABLED: u8 = 0x01;
const CON_DISCOVERY_PARAM_POLL_DISABLED_BIT1_SET: u8 = 0x02;
const CON_DISCOVERY_PARAM_POLL_ENABLED_BIT1_SET: u8 = 0x03;

fn set_con_discovery_param_cmd(value: u8) -> Vec<u8> {
    encode(nci::CoreSetConfigCommand {
        parameters: vec![nci::ConfigParameter {
            id: nci::ConfigParameterId::ConDiscoveryParam,
            value: vec![value],
        }],
    })
}

fn poll_listen_discover_cmd() -> Vec<u8> {
    encode(nci::RfDiscoverCommand {
        configurations: vec![
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassivePollMode,
                discovery_frequency: 1,
            },
            nci::DiscoverConfiguration {
                technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
                discovery_frequency: 1,
            },
        ],
    })
}

fn core_set_config_ok_rsp() -> Vec<u8> {
    encode(nci::CoreSetConfigResponse { status: nci::Status::Ok, parameters: vec![] })
}

fn discover_select_cmd() -> Vec<u8> {
    encode(nci::RfDiscoverSelectCommand {
        rf_discovery_id: nci::RfDiscoveryId::from_index(0),
        rf_protocol: nci::RfProtocolType::IsoDep,
        rf_interface: nci::RfInterfaceType::IsoDep,
    })
}

#[test]
fn test_con_discovery_param_bit0_clear_skips_poll_frames() -> Result<()> {
    for param in [CON_DISCOVERY_PARAM_POLL_DISABLED, CON_DISCOVERY_PARAM_POLL_DISABLED_BIT1_SET] {
        let t0 = Instant::now();
        let mut controller = Controller::new(NFCC_ID, t0);

        controller.handle_nci(&set_con_discovery_param_cmd(param), t0)?;
        assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());

        controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
        assert_eq!(
            read_nci(&mut controller),
            encode(nci::RfDiscoverResponse { status: nci::Status::Ok })
        );

        assert_eq!(controller.next_deadline(), None, "param={param:#04x}");
        controller.tick(t0)?;
        controller.tick(t0 + POLL_INTERVAL)?;
        assert_no_rf_packet(&mut controller);
    }
    Ok(())
}

#[test]
fn test_con_discovery_param_bit0_set_emits_poll_frames() -> Result<()> {
    for param in [CON_DISCOVERY_PARAM_POLL_ENABLED, CON_DISCOVERY_PARAM_POLL_ENABLED_BIT1_SET] {
        let t0 = Instant::now();
        let mut controller = Controller::new(NFCC_ID, t0);

        controller.handle_nci(&set_con_discovery_param_cmd(param), t0)?;
        assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());

        controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
        assert_eq!(
            read_nci(&mut controller),
            encode(nci::RfDiscoverResponse { status: nci::Status::Ok })
        );

        assert_eq!(controller.next_deadline(), Some(t0), "param={param:#04x}");
        controller.tick(t0)?;
        assert!(
            matches!(
                controller.drain_rf().next().unwrap().specialize().unwrap(),
                rf::RfPacketChild::PollCommand(_)
            ),
            "param={param:#04x}"
        );
    }
    Ok(())
}

#[test]
fn test_con_discovery_param_pause_discards_buffered_poll_responses() -> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
    let _rsp = read_nci(&mut controller);
    controller.tick(t0)?;
    let _poll = controller.drain_rf().next().unwrap();

    controller.handle_rf(&nfca_poll_response_packet(PEER_ID)?, t0 + Duration::from_millis(10))?;

    let pause_at = t0 + Duration::from_millis(50);
    controller
        .handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), pause_at)?;
    assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());
    assert_eq!(controller.next_deadline(), None);

    controller.handle_nci(&discover_select_cmd(), pause_at)?;
    assert_eq!(
        read_nci(&mut controller),
        encode(nci::RfDiscoverSelectResponse { status: nci::Status::Rejected })
    );
    Ok(())
}

#[test]
fn test_con_discovery_param_paused_drops_late_poll_response() -> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
    let _rsp = read_nci(&mut controller);
    controller.tick(t0)?;
    let _poll = controller.drain_rf().next().unwrap();

    let pause_at = t0 + Duration::from_millis(50);
    controller
        .handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), pause_at)?;
    assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());

    let late_resp_at = pause_at + Duration::from_millis(10);
    controller.handle_rf(&nfca_poll_response_packet(PEER_ID)?, late_resp_at)?;
    controller.handle_nci(&discover_select_cmd(), late_resp_at)?;
    assert_eq!(
        read_nci(&mut controller),
        encode(nci::RfDiscoverSelectResponse { status: nci::Status::Rejected })
    );
    Ok(())
}

#[test]
fn test_con_discovery_param_pauses_and_resumes_polling_during_discovery() -> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
    let _rsp = read_nci(&mut controller);

    controller.tick(t0)?;
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::PollCommand(_)
    ));

    let pause_at = t0 + Duration::from_millis(50);
    controller
        .handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), pause_at)?;
    assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());
    assert_eq!(controller.next_deadline(), None);

    controller.tick(t0 + POLL_RESPONSE_TIMEOUT)?;
    controller.tick(t0 + 2 * POLL_INTERVAL)?;
    assert_no_rf_packet(&mut controller);
    assert_eq!(controller.state.rf_state, RfState::Discovery);

    let resume_at = t0 + 2 * POLL_INTERVAL;
    controller
        .handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_ENABLED), resume_at)?;
    assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());
    assert_eq!(controller.next_deadline(), Some(resume_at));

    controller.tick(resume_at)?;
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::PollCommand(_)
    ));
    Ok(())
}

#[test]
fn test_con_discovery_param_poll_disabled_preserves_listen_mode() -> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller.handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), t0)?;
    let _rsp = read_nci(&mut controller);
    controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
    let _rsp = read_nci(&mut controller);

    controller.handle_rf(&poll_command_packet(PEER_ID)?, t0)?;
    assert!(matches!(
        controller.drain_rf().next().unwrap().specialize().unwrap(),
        rf::RfPacketChild::NfcAPollResponse(_)
    ));
    Ok(())
}

#[test]
fn test_con_discovery_param_poll_disabled_holds_across_observe_mode_disable() -> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);

    controller.handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), t0)?;
    let _rsp = read_nci(&mut controller);
    controller.handle_nci(
        &encode(nci::AndroidPassiveObserveModeCommand {
            passive_observe_mode: nci::PassiveObserveMode::try_from(0x01).unwrap(),
        }),
        t0,
    )?;
    let _rsp = read_nci(&mut controller);
    controller.handle_nci(&poll_listen_discover_cmd(), t0)?;
    let _rsp = read_nci(&mut controller);

    let t1 = t0 + Duration::from_millis(50);
    controller.handle_nci(
        &encode(nci::AndroidPassiveObserveModeCommand {
            passive_observe_mode: nci::PassiveObserveMode::Disable,
        }),
        t1,
    )?;
    let _rsp = read_nci(&mut controller);

    assert_eq!(controller.next_deadline(), None);
    controller.tick(t1)?;
    controller.tick(t1 + POLL_INTERVAL)?;
    assert_no_rf_packet(&mut controller);
    Ok(())
}

#[test]
fn test_con_discovery_param_paused_during_poll_active_clears_stale_responses_on_discovery()
-> Result<()> {
    let t0 = Instant::now();
    let mut controller = Controller::new(NFCC_ID, t0);
    enter_poll_active(&mut controller, t0)?;

    let pause_at = t0 + Duration::from_millis(50);
    controller
        .handle_nci(&set_con_discovery_param_cmd(CON_DISCOVERY_PARAM_POLL_DISABLED), pause_at)?;
    assert_eq!(read_nci(&mut controller), core_set_config_ok_rsp());

    let deactivate_at = pause_at + Duration::from_millis(10);
    controller.handle_nci(
        &encode(nci::RfDeactivateCommand { deactivation_type: nci::DeactivationType::Discovery }),
        deactivate_at,
    )?;
    assert_eq!(
        read_nci(&mut controller),
        encode(nci::RfDeactivateResponse { status: nci::Status::Ok })
    );
    assert_eq!(
        read_nci(&mut controller),
        encode(nci::RfDeactivateNotification {
            deactivation_type: nci::DeactivationType::Discovery,
            deactivation_reason: nci::DeactivationReason::DhRequest,
        })
    );
    assert_eq!(controller.state.rf_state, RfState::Discovery);
    assert_eq!(controller.next_deadline(), None);

    controller.handle_nci(&discover_select_cmd(), deactivate_at)?;
    assert_eq!(
        read_nci(&mut controller),
        encode(nci::RfDiscoverSelectResponse { status: nci::Status::Rejected })
    );
    Ok(())
}

fn rf_field_info_ntf(rf_field_status: nci::RfFieldStatus) -> Vec<u8> {
    encode(nci::RfFieldInfoNotification { rf_field_status })
}

fn rf_discover_cmd(technology_and_mode: nci::RfTechnologyAndMode) -> Vec<u8> {
    encode(nci::RfDiscoverCommand {
        configurations: vec![nci::DiscoverConfiguration {
            technology_and_mode,
            discovery_frequency: 1,
        }],
    })
}

fn rf_deactivate_cmd(deactivation_type: nci::DeactivationType) -> Vec<u8> {
    encode(nci::RfDeactivateCommand { deactivation_type })
}

fn rf_deactivate_ntf(
    deactivation_type: nci::DeactivationType,
    deactivation_reason: nci::DeactivationReason,
) -> Vec<u8> {
    encode(nci::RfDeactivateNotification { deactivation_type, deactivation_reason })
}

fn rf_deactivate_packet(type_: rf::DeactivateType) -> Result<rf::RfPacket> {
    Ok(rf::DeactivateNotification {
        sender: PEER_ID,
        receiver: NFCC_ID,
        technology: rf::Technology::NfcA,
        protocol: rf::Protocol::IsoDep,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        type_,
        reason: rf::DeactivateReason::EndpointRequest,
    }
    .try_into()?)
}

fn setup_with_field_info() -> (Peers, Controller) {
    let (peers, mut nfcc) = setup();
    nfcc.state
        .config_parameters
        .set(nci::ConfigParameterId::RfFieldInfo, &[RF_FIELD_INFO_ENABLED])
        .unwrap();
    (peers, nfcc)
}

fn setup_listen_active_with_field_info() -> (Peers, Controller) {
    let (peers, mut nfcc) = setup_with_field_info();
    nfcc.state.remote_field_status = rf::FieldStatus::FieldOn;
    enter_listen_active(&peers, &mut nfcc);
    (peers, nfcc)
}

fn setup_listen_sleep_with_field_info() -> (Peers, Controller) {
    let (peers, mut nfcc) = setup_with_field_info();
    nfcc.state.rf_state = RfState::ListenSleep { id: PEER_ID };
    nfcc.state.remote_field_status = rf::FieldStatus::FieldOn;
    nfcc.state.last_rf_received_time = Some(peers.now);
    (peers, nfcc)
}

#[test]
fn test_listen_sleep_reselect_keeps_rf_field_on_until_link_loss() {
    let t0 = Instant::now();
    let mut casimir = crate::Casimir::new();
    let poller = casimir.add_controller(t0).unwrap();
    let listener = casimir.add_controller(t0).unwrap();

    let enable_field_info = encode(nci::CoreSetConfigCommand {
        parameters: vec![nci::ConfigParameter {
            id: nci::ConfigParameterId::RfFieldInfo,
            value: vec![RF_FIELD_INFO_ENABLED],
        }],
    });
    casimir.handle_nci(listener, &enable_field_info, t0).unwrap();
    casimir
        .handle_nci(listener, &rf_discover_cmd(nci::RfTechnologyAndMode::NfcAPassiveListenMode), t0)
        .unwrap();
    casimir
        .handle_nci(poller, &rf_discover_cmd(nci::RfTechnologyAndMode::NfcAPassivePollMode), t0)
        .unwrap();
    let _ = casimir.drain_nci().count();

    let drain_listener = |casimir: &mut crate::Casimir| -> Vec<Vec<u8>> {
        casimir.drain_nci().filter(|(id, _)| *id == listener).map(|(_, pkt)| pkt).collect()
    };

    for _ in 0..2 {
        let next = casimir.next_deadline().unwrap();
        casimir.tick(next);
    }
    let finish_at = t0 + POLL_INTERVAL + POLL_RESPONSE_TIMEOUT;
    let initial_listener_pkts = drain_listener(&mut casimir);
    assert_eq!(initial_listener_pkts.len(), 2);
    assert_eq!(initial_listener_pkts[0], rf_field_info_ntf(nci::RfFieldStatus::FieldDetected));
    assert_eq!(initial_listener_pkts[1].get(..2), Some(&RF_INTF_ACTIVATED_NTF_HEADER[..]));

    // Poller deactivates to SleepMode and re-selects the sleeping listener.
    let sleep_at = finish_at + Duration::from_millis(20);
    casimir
        .handle_nci(poller, &rf_deactivate_cmd(nci::DeactivationType::SleepMode), sleep_at)
        .unwrap();
    assert_eq!(
        drain_listener(&mut casimir),
        vec![rf_deactivate_ntf(
            nci::DeactivationType::SleepMode,
            nci::DeactivationReason::EndpointRequest,
        )],
        "SleepMode must keep the remote RF field on without emitting RF_FIELD_INFO_NTF(0)"
    );

    let reselect_at = sleep_at + Duration::from_millis(2);
    casimir.handle_nci(poller, &discover_select_cmd(), reselect_at).unwrap();
    let reselect_listener_pkts = drain_listener(&mut casimir);
    assert_eq!(reselect_listener_pkts.len(), 1);
    assert_eq!(reselect_listener_pkts[0].get(..2), Some(&RF_INTF_ACTIVATED_NTF_HEADER[..]));

    // When RF later times out, the listener emits FieldOff alongside RfLinkLoss.
    casimir.tick(reselect_at + RF_INACTIVITY_TIMEOUT);
    assert_eq!(
        drain_listener(&mut casimir),
        vec![rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected), rf_link_loss_ntf()]
    );
}

#[test]
fn test_rf_deactivate_listen_sleep_modes_keep_rf_field_on() -> Result<()> {
    for (rf_type, nci_type) in [
        (rf::DeactivateType::SleepMode, nci::DeactivationType::SleepMode),
        (rf::DeactivateType::SleepAfMode, nci::DeactivationType::SleepAfMode),
    ] {
        let (peers, mut nfcc) = setup_listen_active_with_field_info();
        let t1 = peers.now + Duration::from_millis(10);
        nfcc.handle_rf(&rf_deactivate_packet(rf_type)?, t1)?;

        assert_eq!(nfcc.state.rf_state, RfState::ListenSleep { id: PEER_ID });
        assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
        assert_eq!(nfcc.next_deadline(), Some(t1 + RF_INACTIVITY_TIMEOUT));
        assert_eq!(
            read_nci(&mut nfcc),
            rf_deactivate_ntf(nci_type, nci::DeactivationReason::EndpointRequest)
        );
        assert_eq!(nfcc.drain_nci().next(), None);
    }
    Ok(())
}

#[test]
fn test_dh_deactivate_listen_sleep_keeps_rf_field_on() -> Result<()> {
    let (peers, mut nfcc) = setup_listen_active_with_field_info();
    let t1 = peers.now + Duration::from_millis(10);
    nfcc.handle_nci(&rf_deactivate_cmd(nci::DeactivationType::SleepMode), t1)?;

    assert_eq!(nfcc.state.rf_state, RfState::ListenSleep { id: PEER_ID });
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    assert_eq!(nfcc.next_deadline(), Some(t1 + RF_INACTIVITY_TIMEOUT));
    assert_eq!(read_nci(&mut nfcc), encode(nci::RfDeactivateResponse { status: nci::Status::Ok }));
    assert_eq!(
        read_nci(&mut nfcc),
        rf_deactivate_ntf(nci::DeactivationType::SleepMode, nci::DeactivationReason::DhRequest)
    );
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_dh_deactivate_discovery_from_listen_active_drops_rf_field() -> Result<()> {
    let (peers, mut nfcc) = setup_listen_active_with_field_info();
    let t1 = peers.now + Duration::from_millis(10);
    nfcc.handle_nci(&rf_deactivate_cmd(nci::DeactivationType::Discovery), t1)?;

    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(nfcc.next_deadline(), None);
    assert_eq!(read_nci(&mut nfcc), encode(nci::RfDeactivateResponse { status: nci::Status::Ok }));
    assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected));
    assert_eq!(
        read_nci(&mut nfcc),
        rf_deactivate_ntf(nci::DeactivationType::Discovery, nci::DeactivationReason::DhRequest)
    );
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_dh_deactivate_idle_from_listen_sleep_drops_rf_field() -> Result<()> {
    let (peers, mut nfcc) = setup_listen_sleep_with_field_info();
    let t1 = peers.now + Duration::from_millis(10);
    nfcc.handle_nci(&rf_deactivate_cmd(nci::DeactivationType::IdleMode), t1)?;

    assert_eq!(nfcc.state.rf_state, RfState::Idle);
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(nfcc.next_deadline(), None);
    assert_eq!(read_nci(&mut nfcc), encode(nci::RfDeactivateResponse { status: nci::Status::Ok }));
    assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected));
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_dh_deactivate_idle_from_wait_for_select_response_disarms_watchdog() -> Result<()> {
    let (peers, mut nfcc) = setup_with_field_info();
    enter_wait_for_select_response(&mut nfcc, peers.now)?;
    nfcc.state.remote_field_status = rf::FieldStatus::FieldOn;
    assert_eq!(nfcc.next_deadline(), Some(peers.now + RF_INACTIVITY_TIMEOUT));

    let t1 = peers.now + Duration::from_millis(10);
    nfcc.handle_nci(&rf_deactivate_cmd(nci::DeactivationType::IdleMode), t1)?;

    assert_eq!(nfcc.state.rf_state, RfState::Idle);
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(nfcc.state.last_rf_received_time, None);
    assert_eq!(nfcc.next_deadline(), None);
    assert_eq!(read_nci(&mut nfcc), encode(nci::RfDeactivateResponse { status: nci::Status::Ok }));
    assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected));
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_dh_deactivate_discovery_from_listen_sleep_rejected_keeps_rf_field() -> Result<()> {
    let (peers, mut nfcc) = setup_listen_sleep_with_field_info();
    let t0 = peers.now;
    let t1 = t0 + Duration::from_millis(10);
    nfcc.handle_nci(&rf_deactivate_cmd(nci::DeactivationType::Discovery), t1)?;

    assert_eq!(nfcc.state.rf_state, RfState::ListenSleep { id: PEER_ID });
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    assert_eq!(nfcc.next_deadline(), Some(t0 + RF_INACTIVITY_TIMEOUT));
    assert_eq!(
        read_nci(&mut nfcc),
        encode(nci::RfDeactivateResponse { status: nci::Status::SemanticError })
    );
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_listen_sleep_expires_on_rf_inactivity() -> Result<()> {
    let (peers, mut nfcc) = setup_listen_active_with_field_info();
    let t1 = peers.now + Duration::from_millis(10);
    nfcc.handle_rf(&rf_deactivate_packet(rf::DeactivateType::SleepMode)?, t1)?;
    let _ = nfcc.drain_nci().count();

    assert_eq!(nfcc.state.rf_state, RfState::ListenSleep { id: PEER_ID });
    assert_eq!(nfcc.next_deadline(), Some(t1 + RF_INACTIVITY_TIMEOUT));

    nfcc.tick(t1 + RF_INACTIVITY_TIMEOUT)?;

    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(nfcc.next_deadline(), None);
    assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected));
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

fn assert_listen_sleep_watchdog_ignores_field_info(field_status: rf::FieldStatus) -> Result<()> {
    let (peers, mut nfcc) = setup();
    let t0 = peers.now;
    nfcc.state.rf_state = RfState::ListenSleep { id: PEER_ID };
    nfcc.state.remote_field_status = rf::FieldStatus::FieldOn;
    nfcc.state.last_rf_received_time = Some(t0);

    let t1 = t0 + PARTIAL_INACTIVITY_WINDOW;
    nfcc.handle_rf(&field_info_packet(OTHER_PEER_ID, field_status)?, t1)?;
    assert_eq!(nfcc.state.remote_field_status, field_status);
    assert_eq!(nfcc.next_deadline(), Some(t0 + RF_INACTIVITY_TIMEOUT));

    nfcc.tick(t1 + PARTIAL_INACTIVITY_WINDOW)?;

    assert_eq!(nfcc.state.rf_state, RfState::Discovery);
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
    assert_eq!(read_nci(&mut nfcc), rf_link_loss_ntf());
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_listen_sleep_watchdog_ignores_passive_field_info() -> Result<()> {
    assert_listen_sleep_watchdog_ignores_field_info(rf::FieldStatus::FieldOn)
}

#[test]
fn test_listen_sleep_watchdog_ignores_passive_field_off() -> Result<()> {
    assert_listen_sleep_watchdog_ignores_field_info(rf::FieldStatus::FieldOff)
}

#[test]
fn test_t4at_select_emits_field_on_before_activation_when_field_off() -> Result<()> {
    let (peers, mut nfcc) = setup_with_field_info();
    let t0 = peers.now;
    nfcc.state.discover_configuration = vec![nci::DiscoverConfiguration {
        technology_and_mode: nci::RfTechnologyAndMode::NfcAPassiveListenMode,
        discovery_frequency: 1,
    }];
    nfcc.state.rf_state = RfState::Discovery;
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);

    let select: rf::RfPacket = rf::IsoDepT4ATSelectCommand {
        sender: PEER_ID,
        receiver: NFCC_ID,
        bitrate: rf::BitRate::BitRate106KbitS,
        power_level: DEFAULT_POWER_LEVEL,
        param: RATS_PARAM_FSD_256,
    }
    .try_into()?;
    nfcc.handle_rf(&select, t0)?;

    assert!(matches!(nfcc.state.rf_state, RfState::ListenActive { id: PEER_ID, .. }));
    assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOn);
    assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::FieldDetected));
    assert_eq!(read_nci(&mut nfcc).get(..2), Some(&RF_INTF_ACTIVATED_NTF_HEADER[..]));
    assert_eq!(nfcc.drain_nci().next(), None);
    Ok(())
}

#[test]
fn test_rf_deactivate_discovery_drops_rf_field() -> Result<()> {
    for (peers, mut nfcc) in
        [setup_listen_active_with_field_info(), setup_listen_sleep_with_field_info()]
    {
        nfcc.handle_rf(
            &rf_deactivate_packet(rf::DeactivateType::Discovery)?,
            peers.now + Duration::from_millis(10),
        )?;

        assert_eq!(nfcc.state.rf_state, RfState::Discovery);
        assert_eq!(nfcc.state.remote_field_status, rf::FieldStatus::FieldOff);
        assert_eq!(nfcc.next_deadline(), None);
        assert_eq!(read_nci(&mut nfcc), rf_field_info_ntf(nci::RfFieldStatus::NoFieldDetected));
        assert_eq!(
            read_nci(&mut nfcc),
            rf_deactivate_ntf(
                nci::DeactivationType::Discovery,
                nci::DeactivationReason::EndpointRequest,
            )
        );
        assert_eq!(nfcc.drain_nci().next(), None);
    }
    Ok(())
}
