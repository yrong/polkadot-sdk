# Snowbridge leanVM verifier

This experimental crate verifies a leanVM aggregate proof for a nonempty set of
distinct leanXMSS public keys signing one 40-byte message. The caller supplies
the expected keys and message, authenticates the signers and checks quorum.
The aggregate does not identify which XMSS leaf signed each message.

This crate does not change the beacon light client. PQ Orbit removes sync
committees. A light client needs a separate rule for authenticating the signer
set and proving finality.

## Source

The execution verifier in `src/verifier` is adapted from
[leanVM's verifier](https://github.com/leanEthereum/leanVM/tree/bf2fbc09607809b6f000755e0a2d435c1005b074/crates/verifier)
under the included MIT license. It uses `core` and `alloc` and reads the prepared
aggregation guest directly. The public input and deferred bytecode check follow
[aggregate verification](https://github.com/leanEthereum/leanVM/blob/bf2fbc09607809b6f000755e0a2d435c1005b074/crates/aggregation/src/proof.rs)
with an empty leanSPHINCS list and no DA commitment.

## Checks

From this directory, run

```sh
cargo test --release --locked --no-default-features
cargo build --release --locked --no-default-features --target wasm32v1-none
```

The leaf proof uses the public vector from
[ethereum/consensus-specs#6005](https://github.com/ethereum/consensus-specs/pull/6005).
The recursive proof covers one child with 512 synthetic signers of a padded
signing root. The signer count is a test input.

## Reproducing the artifacts

The runtime build uses the checked-in files. Only regeneration needs nightly
Cargo with script support and Python with `py-lean-pq==0.24.0b1`.

```sh
cargo +nightly -Zscript run --manifest-path prepare-guest.rs --release
curl -fsSL https://raw.githubusercontent.com/ethereum/consensus-specs/03107a1c5d2887705eea858932676f1b26ef1370/tests/core/pyspec/eth_consensus_specs/utils/xmss_kat.json |
    python3 tests/generate.py
git diff --exit-code -- guest.dat tests/
```

The generator obtains the guest and its Fiat-Shamir IV from the same pinned
upstream program. It groups equal nonzero words within each block and stores
the differences between successive positions. This lets the verifier evaluate
the guest without compiling it or allocating its 64 MiB table at runtime.
