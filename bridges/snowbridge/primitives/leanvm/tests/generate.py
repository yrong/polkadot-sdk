# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: 2026 Snowfork <contact@snowfork.com>

"""Generate fixtures with py-lean-pq==0.24.0b1 and the public #6005 vector on stdin."""
import hashlib
import json
import sys
from pathlib import Path

import py_lean_pq as pq

here = Path(__file__).parent
pq.setup(2)
pq.set_low_memory(True)


def save(name, entries, proof):
    claims = [(key, msg) for key, msg, _ in entries]
    pq.Aggregate.from_bytes(proof, xmss_claims=claims)
    (here / f"{name}.pubkeys").write_bytes(b"".join(key for key, _ in claims))
    (here / f"{name}.message").write_bytes(claims[0][1])
    (here / f"{name}.proof").write_bytes(proof)


vector = json.load(sys.stdin)
entry = tuple(bytes.fromhex(vector[k].removeprefix("0x")) for k in ("pubkey", "message", "signature"))
save("leaf", [entry], pq.aggregate(xmss=[entry]).to_bytes())

message = hashlib.sha256(b"benchmark signing root").digest() + bytes(8)
entries = []
for i in range(512):
    seed = hashlib.sha256(b"test only" + i.to_bytes(4, "little")).digest()
    key = pq.XmssSecretKey.from_seed_pruned(seed, 0, 0)
    entries.append((key.public_key, message, key.sign(message, 0)))
child = pq.aggregate(xmss=entries)
save("recursive", entries, pq.aggregate(children=[child]).to_bytes())
