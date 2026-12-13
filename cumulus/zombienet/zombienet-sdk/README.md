# How to run locally

As a prerequisite, the `test-parachain` and `polkadot` binaries need to be installed or available under `$PATH`.

The following commands need to be run from the repository root:
```
# install test-parachain
cargo install --path ./cumulus/test/service --locked
# install polkadot
cargo install --path ./polkadot --locked
```

The following command launches the tests:

```
ZOMBIE_PROVIDER=native cargo test --release -p cumulus-zombienet-sdk-tests --features zombie-ci
```

You can also just use `run.sh` that setups everything for you and runs the tests.

In addition, you can specify a base directory with `ZOMBIENET_SDK_BASE_DIR=/my/dir/of/choice`. All chain files and logs
will be placed in that directory.

## Demonstrate same-block inclusion

Run the native Rococo test from the repository root with binaries from this branch.

```sh
cargo build --release -p polkadot-test-malus --bin malus
bash cumulus/zombienet/zombienet-sdk/run-spec-msg.sh spec_msg_v3_joint_enactment
```

Only the receiver enables `--spec-msg-optimistic`. Validators withhold availability for
the sender's new commitment until the receiver has a quorum. The test releases the sender
and checks that both V3 candidate hashes appear in the same finalized relay block.

In `target/spec-msg-e2e/spec_msg_v3_joint_enactment.log`, look for `Joint enactment`.
The preceding lines show the matching root and the two candidate hashes. The last check
follows the tagged XCM to successful execution on the receiver.

## Demonstrate catch-up recovery

Build `malus` as above, then run:

```sh
bash cumulus/zombienet/zombienet-sdk/run-spec-msg.sh spec_msg_v3_catch_up_recovery
```

Validators withhold the sender until both candidates time out. A second sender collator, Eve,
then catches up, the original collator stops, and Eve resubmits the same sealed blocks. The
receiver retries its own sealed block against the included root.

In `target/spec-msg-e2e/spec_msg_v3_catch_up_recovery.log`, look for `Eve resubmitted sender head`
and `Receiver retry included`. The last lines show both XCMs executing on the receiver.
