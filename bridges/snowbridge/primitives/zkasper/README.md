# Snowbridge zkasper verifier PoC

Verify archived Ethereum mainnet finality proofs in Substrate Wasmtime. The verifier accepts
the uncompressed Poseidon1 stream-final format used by [zkasper](https://github.com/zkasperlabs/zkasper/tree/996816e2723dc8e0c6cd8441ea38497ce1be5b49).
These proofs cover BLS votes. This experiment makes no changes to any deployed runtime.

Run from the SDK root with the Wasm build enabled.

```sh
cargo test --locked -p snowbridge-zkasper-verifier --test mainnet
```

The test seeds the Ethereum client mock with the [mainnet header at slot 15041984](https://ethereum-beacon-api.publicnode.com/eth/v1/beacon/headers/15041984).
It uses [proof 470063](https://api.zkasper.com/v1/proofs/470063) and
[the published accumulator](https://api.zkasper.com/v1/epochs/470063).
The fixture SHA-256 is `b8ba705f7002d582a0ab114da336b9f8eaeb50e0a779ff9af84db443d7432c30`.
The SDK builds a standalone Wasm module so the host can run the same verifier without
the native proving libraries.

The expected checkpoint includes its epoch, block root and validator accumulator commitment.
A successful proof finalizes that checkpoint and returns its boundary state root. It also
justifies the next checkpoint. Pass that checkpoint and its accumulator to the next verification.
For example, proof 470063 finalizes epoch 470062. Epoch 470063 still needs a second proof.

## Trust assumptions

The [setup key](https://github.com/zkasperlabs/zkasper/blob/996816e2723dc8e0c6cd8441ea38497ce1be5b49/crates/common/src/recursion.rs#L81-L115)
comes from zkasper. The program key and starting accumulator come from the archive.
Before trusting a proof, independently rebuild the guest, derive the accumulator from a trusted
state and authenticate each [intermediate state root](https://github.com/zkasperlabs/zkasper/blob/6fe405aa535bb379614265e95c60943d9ccbf2ab/docs/shared/assumptions.md).

The test leaves the stored checkpoint unchanged. Importing headers requires a verified
`block_roots` branch for later ancestry checks. Skipped boundary slots need separate handling
because the epoch boundary state can differ from the finalized block's post-state.
