// SPDX-License-Identifier: Apache-2.0

use hex_literal::hex;
use snowbridge_beacon_primitives::BeaconHeader;
use sp_core::H256;

pub const ACCUMULATOR: [u8; 32] =
	hex!("2a2f530423298cf5057aac83b6508eaf9fccab85be9b4e9666f65931c640fae8");

pub fn header_and_history() -> (BeaconHeader, H256, [H256; 6]) {
	let header = BeaconHeader {
		slot: 15_041_984,
		proposer_index: 1_435_396,
		parent_root: hex!("f9e01028995cf8af5a319d5117a42a0868774bef54cfe62acae8cd338c0236b6")
			.into(),
		state_root: hex!("450095b739aca79af13cad624b3bacf3ab8fedfb1f99c348c3ef9a2b16cdb51e").into(),
		body_root: hex!("e7378a109251f7b688efb12bfc90d69ebaafaf7059e817de615a2d5d969f1d2a").into(),
	};
	let block_roots_root =
		H256(hex!("6bee1a05a832869442156ad8d785afead8f258553d817c807c01dfb59f9880fe"));
	let block_roots_branch = [
		hex!("8cdf3806e7d5b282cb1e3e2a6c99d9994457032d109416a7c07bffaeba0c788b").into(),
		hex!("77dd462de5dd51044107f3cce17b1939930f82cd3d31af1cd9480e59a0b0db71").into(),
		hex!("7c7fd2d48389b917e7585074b911fe92eaffd3993776383af6cddb7e7c48d488").into(),
		hex!("fdbe7fc9ed520d77dc6f7a40718088d333f7a285cdba9527f3c8b4a6668e1d51").into(),
		hex!("2e9692a242ed26e7af5d32846724cdac01f95246c84ae29696932e45b0b385bd").into(),
		hex!("32356b691ea7847d8c86534bc28032255d66a26147d082999528399f03a20118").into(),
	];
	(header, block_roots_root, block_roots_branch)
}

#[cfg(all(feature = "runtime-benchmarks", not(target_arch = "wasm32")))]
pub fn skipped_boundary() -> (BeaconHeader, H256, [H256; 6]) {
	let header = BeaconHeader {
		slot: 15_041_279,
		proposer_index: 2_335_855,
		parent_root: hex!("00a1fa8b3e6dbfb335cf3ac8700fc04896437a179f6ef522148be7d2f3dd6aaf")
			.into(),
		state_root: hex!("e90d5773ff3c190cdb1bbbfdf7b87b67d367ad5a9622d37ac945d1479d1182de").into(),
		body_root: hex!("02326aaded0f6cca57adb5e36cb1f99b53dbb6d4b050c0deb32f2a0c91589dc0").into(),
	};
	(
		header,
		hex!("df5910c3fa5d9b4d18867da7ac9ea93ac1b90142eaba843457fececcafeccad9").into(),
		[
			hex!("533315f20e48e956b2b601058e8e93c3fb70d4e6a476834cbae09d336e0e8b64").into(),
			hex!("5a9792138d79416b392a814d231da142fcbc966cc3309d112692a89fbc042696").into(),
			hex!("166da63980665e152ba62bece4ef6079a1527df32fbdd47113314fd963939e09").into(),
			hex!("acf3bd78800a573cc79d9643afa9de88bc6c6b17d0b26facfb7b856babad0198").into(),
			hex!("2d25d2792771bb8f5c13a5705ce6127abec63009163255516b6c09a4fb6e921c").into(),
			hex!("16e3ad2adebcecd2d76201059eac92d94d97b3318409cd40870ccc65c463eb99").into(),
		],
	)
}

#[cfg(all(feature = "runtime-benchmarks", not(target_arch = "wasm32")))]
pub fn boundary_history() -> (H256, [H256; 6]) {
	(
		hex!("8dc8e9988eabe8dc1731b003b16ede848f6278a0f6694205cc687f7eab457ae5").into(),
		[
			hex!("ecf75e1cbfb1062d5ac5806eadba19bb1ecb52cfe27b404fd015531b87bc683f").into(),
			hex!("0d5c4a44899b5463d8af58e70bce154594b37e937ef08ec75104ddce22364377").into(),
			hex!("23ef62b7b182a2f1211dd7004be391fd538b5e3a6d12de2564ab70de33e6d250").into(),
			hex!("d3f931c55fda634e48047488906568efe07b5b2bfaabf738fd66daa1fcfa6216").into(),
			hex!("83e2a6aaa4053275328f09303b34ddb879b267c499c731e3d4cff41b089dda85").into(),
			hex!("54b30a5276220e9043a46f631bfa6800be5740526bee59f3605605a7bf211c12").into(),
		],
	)
}
