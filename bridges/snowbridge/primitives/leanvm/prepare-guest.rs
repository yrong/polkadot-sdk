---
[package]
edition = "2024"

[dependencies]
aggregation = { git = "https://github.com/leanEthereum/leanVM", rev = "bf2fbc09607809b6f000755e0a2d435c1005b074" }
---
// SPDX-License-Identifier: Apache-2.0
use std::{collections::BTreeMap, fs};

fn main() -> std::io::Result<()> {
	let guest = aggregation::unified_guest();
	let code = guest.stacked_bytecode();
	assert_eq!(code.len(), 1 << 23);
	let mut out = guest.bytecode().fiat_shamir_iv().to_vec();
	for block in code.chunks_exact(1 << 14) {
		let mut groups = BTreeMap::<u64, Vec<u16>>::new();
		for (i, &word) in block.iter().enumerate() {
			if word != 0 {
				groups.entry(word).or_default().push(i as u16);
			}
		}
		out.extend((groups.len() as u16).to_le_bytes());
		for (word, positions) in groups {
			out.extend(word.to_le_bytes());
			out.extend((positions.len() as u16).to_le_bytes());
			let mut previous = 0;
			for i in positions {
				out.extend((i - previous).to_le_bytes());
				previous = i;
			}
		}
	}
	fs::write("guest.dat", out)
}
