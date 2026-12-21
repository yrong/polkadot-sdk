# Snowbridge zkasper verifier PoC

Verify archived Ethereum mainnet finality proofs in Substrate Wasmtime. The verifier accepts the
uncompressed Poseidon1 stream-final format used by [zkasper][zkasper]. These proofs cover BLS
votes. This experiment makes no changes to any deployed runtime.

Run from the SDK root with the Wasm build enabled.

```sh
cargo test --locked -p snowbridge-zkasper-verifier --test mainnet
```

The test seeds the Ethereum client mock with the
[mainnet header at slot 15041984][header-15041984]. It uses [proof 470063][proof-470063] and
[the published accumulator][accumulator-470063]. The fixture SHA-256 is
`b8ba705f7002d582a0ab114da336b9f8eaeb50e0a779ff9af84db443d7432c30`. The SDK builds a standalone
Wasm module so the host can run the same verifier without the native proving libraries.

The expected checkpoint includes its epoch, block root and validator accumulator commitment. A
successful proof finalizes that checkpoint and returns its boundary state root. It also
justifies the next checkpoint. Pass that checkpoint and its accumulator to the next
verification. For example, proof 470063 finalizes epoch 470062. Epoch 470063 still needs a
second proof.

The PoC requires consecutive epochs. A relayer can backfill delayed proofs. If Ethereum
finalizes an epoch [by the two-epoch rule][finality], the required proof never exists and
updates stall. Production needs a way to authenticate the intervening validator changes before
advancing past the gap.

## FRAME submission benchmark

Run the isolated Wasm pallet and Gateway receipt test. If `solc` is unavailable, set
`SKIP_PALLET_REVIVE_FIXTURES=1` to skip unrelated Solidity fixtures.

```sh
cargo test --locked --release -p snowbridge-zkasper-verifier \
  --features runtime-benchmarks --test mainnet -- --nocapture --test-threads=1
```

Each submission carries a ZisK proof, a beacon header, the `block_roots` commitment and its SSZ
branch. The isolated pallet checks the header root against the expected checkpoint, verifies the
branch against the header's state root and verifies the proof for that checkpoint. Only then
does it store the finalized header and history commitment. It keeps the justified successor
separate. The original mock retains its checkpoint. The benchmark writes the verified header to
a separate Ethereum client instance.

The test uses the Fulu mainnet layout. For [proof 470041][proof-470041], slot 15041280 was
empty. The checkpoint uses the [block at slot 15041279][header-15041279]. The pallet keeps the
epoch boundary state root separate from that block's post-state root. It rejects a valid history
branch from the later boundary state. The proof's SHA-256 is
`325ac043fed855c6b596e6b8e5cdf6ea55aca4d08d10566345bca3191892865f`.

FRAME measures call decoding and dispatch with a signed origin. One run checks the result, a
separate run tracks storage, and 31 timed runs measure the same call with fresh state. The
output reports median reference time, p95 latency and the storage proof size. Account for the
proof payload separately when estimating block space.

This isolated pallet uses a placeholder weight and runs only in the benchmark module. The
benchmark includes writing the checkpoint to the isolated Ethereum client. It excludes
transaction signature checks, fees and receipt verification. Production weights require
benchmarking the complete call on the target runtime.

## Mainnet Gateway receipt

The isolated Ethereum client starts empty. The Gateway event must fail before proof submission
and after a rejected proof. Only a successful ZK submission supplies the finalized header and
history commitment to this instance. The test then uses Snowbridge's existing ancestry,
execution and receipt verification, decodes the V2 message and checks the mainnet Gateway
address and nonce 765. It stops before queue processing, rewards or XCM dispatch.

The fixture `gateway-event.proof` is a SCALE-encoded `EventProof` for
[transaction 118 in block 25803747][transaction]. The
[beacon block at slot 15041177][header-15041177] is an ancestor of the checkpoint at slot
15041984. We used the [Nimbus consensus archive][nimbus-era] to build the beacon and execution
branches and reconstructed the receipts trie from all 230 receipts in the
[Nimbus execution archive][nimbus-ere]. The reconstructed receipts root matched the execution
payload.

## Trust assumptions

The [setup key][setup-key] comes from zkasper. The program key and starting accumulator come
from the archive. Before trusting a proof, independently rebuild the guest, derive the
accumulator from a trusted state and authenticate each [intermediate state root][assumptions].

## Checking the starting state

The test verifies the SSZ branches for `validators` and `block_roots` against the mainnet
header's state root before seeding the mock. It checks that the stored history commitment
matches the fixture. The proof submission leaves this checkpoint unchanged.

We reconstructed the fixture off-chain from [Nimbus era files][nimbus-era]. At epoch 470062 the
registry held 2,342,307 validators. Rebuilding the [zkasper accumulator][accumulator] from their
public keys and effective balances reproduced the commitment used in this test. The registry
branch alone cannot prove this conversion.

A verifier also needs to check which state each accumulator update used. The
[stream output][stream-output] publishes the finalized boundary state root and both accumulator
commitments. It omits the destination state root of the epoch diff. A consumer cannot compare
that root with the next finalized boundary using these outputs alone. A production design needs
this binding, including epochs where a missed first slot separates the boundary state from the
checkpoint block's post-state.

[zkasper]: https://github.com/zkasperlabs/zkasper/tree/996816e2723dc8e0c6cd8441ea38497ce1be5b49
[header-15041984]: https://ethereum-beacon-api.publicnode.com/eth/v1/beacon/headers/15041984
[proof-470063]: https://api.zkasper.com/v1/proofs/470063
[accumulator-470063]: https://api.zkasper.com/v1/epochs/470063
[finality]: https://github.com/zkasperlabs/zkasper/blob/6fe405aa535bb379614265e95c60943d9ccbf2ab/docs/finality/assumptions.md#the-ffg-source-is-constrained-so-finalized-epochs-may-have-gaps
[proof-470041]: https://api.zkasper.com/v1/proofs/470041
[header-15041279]: https://ethereum-beacon-api.publicnode.com/eth/v1/beacon/headers/15041279
[transaction]: https://etherscan.io/tx/0x52551c10baada67d496f5d5991b6e24e7348a1ce3fca7d593966e9fcd210f6b1
[header-15041177]: https://ethereum-beacon-api.publicnode.com/eth/v1/beacon/headers/15041177
[nimbus-era]: https://mainnet.era.nimbus.team/
[nimbus-ere]: https://mainnet.ere.nimbus.team/
[setup-key]: https://github.com/zkasperlabs/zkasper/blob/996816e2723dc8e0c6cd8441ea38497ce1be5b49/crates/common/src/recursion.rs#L81-L115
[assumptions]: https://github.com/zkasperlabs/zkasper/blob/6fe405aa535bb379614265e95c60943d9ccbf2ab/docs/shared/assumptions.md
[accumulator]: https://github.com/zkasperlabs/zkasper/blob/996816e2723dc8e0c6cd8441ea38497ce1be5b49/crates/common/src/acc.rs
[stream-output]: https://github.com/zkasperlabs/zkasper/blob/996816e2723dc8e0c6cd8441ea38497ce1be5b49/crates/common/src/types.rs#L877-L890
