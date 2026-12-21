# Copyright 2026 The Android Open Source Project
# SPDX-License-Identifier: Apache-2.0

load("@rules_rust//rust:defs.bzl", "rust_binary", "rust_library", "rust_test")

package(default_visibility = ["//visibility:public"])

genrule(
    name = "casimir_nci_packets_rust_gen",
    srcs = ["src/nci_packets.pdl"],
    outs = ["nci_packets.rs"],
    cmd = "$(location @pdl-compiler//:pdlc) --output-format rust $(SRCS) > $(OUTS)",
    tools = ["@pdl-compiler//:pdlc"],
)

genrule(
    name = "casimir_rf_packets_rust_gen",
    srcs = ["src/rf_packets.pdl"],
    outs = ["rf_packets.rs"],
    cmd = "$(location @pdl-compiler//:pdlc) --output-format rust $(SRCS) > $(OUTS)",
    tools = ["@pdl-compiler//:pdlc"],
)

rust_library(
    name = "casimir_lib",
    srcs = [
        "src/controller/android.rs",
        "src/controller/config.rs",
        "src/controller/core.rs",
        "src/controller/data.rs",
        "src/controller/mod.rs",
        "src/controller/nfcee.rs",
        "src/controller/rf.rs",
        "src/controller/tests.rs",
        "src/crc.rs",
        "src/drain_queue.rs",
        "src/lib.rs",
        "src/packets.rs",
        "src/scene.rs",
        ":casimir_nci_packets_rust_gen",
        ":casimir_rf_packets_rust_gen",
    ],
    crate_name = "casimir",
    edition = "2024",
    rustc_env = {
        "OUT_DIR": "..",
    },
    deps = [
        "@bytes",
        "@log",
        "@pdl-runtime",
        "@thiserror",
    ],
)

rust_binary(
    name = "casimir",
    srcs = [
        "src/main.rs",
        "src/transport.rs",
    ],
    edition = "2024",
    deps = [
        ":casimir_lib",
        "@argh",
        "@command-fds",
        "@env_logger",
        "@log",
        "@pdl-runtime",
        "@thiserror",
        "@tokio",
    ],
)

rust_test(
    name = "casimir_tests",
    crate = ":casimir_lib",
)

rust_library(
    name = "casimir_tag_lib",
    srcs = [
        "crates/casimir-tag/src/apdu.rs",
        "crates/casimir-tag/src/lib.rs",
        "crates/casimir-tag/src/t4at/desfire.rs",
        "crates/casimir-tag/src/t4at/mod.rs",
        "crates/casimir-tag/src/t4at/tests/desfire_discovery_tests.rs",
        "crates/casimir-tag/src/t4at/tests/desfire_tests.rs",
        "crates/casimir-tag/src/t4at/tests/fault_tests.rs",
        "crates/casimir-tag/src/t4at/tests/mod.rs",
        "crates/casimir-tag/src/t4at/tests/read_tests.rs",
        "crates/casimir-tag/src/t4at/tests/session_tests.rs",
        "crates/casimir-tag/src/t4at/tests/write_tests.rs",
    ],
    crate_name = "casimir_tag",
    crate_root = "crates/casimir-tag/src/lib.rs",
    edition = "2024",
    deps = [
        ":casimir_lib",
        "@log",
    ],
)

rust_test(
    name = "casimir_tag_tests",
    crate = ":casimir_tag_lib",
)
