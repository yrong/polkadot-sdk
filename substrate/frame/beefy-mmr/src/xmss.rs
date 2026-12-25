// SPDX-License-Identifier: Apache-2.0

//! Experimental switch of the BEEFY authority root from ECDSA to leanXMSS keys.

use crate::{BeefyAuthorities, BeefyNextAuthorities, Config};
use core::marker::PhantomData;
use frame_support::traits::{Get, OneSessionHandler};
use sp_consensus_beefy::{xmss_crypto::Public, ValidatorSetId};
use sp_runtime::BoundToRuntimeAppPublic;

/// Session keys that replace the ECDSA authority root from set `FirstSet` onwards.
///
/// List this after `pallet_beefy` in the session keys, because it overrides the roots that
/// `pallet_beefy` triggers.
///
/// The set before `FirstSet` announces its root, so `FirstSet` must be at least two sets after the
/// one that is active when this is deployed.
pub struct XmssKeys<T, FirstSet>(PhantomData<(T, FirstSet)>);

impl<T, FirstSet> BoundToRuntimeAppPublic for XmssKeys<T, FirstSet> {
	type Public = Public;
}

impl<T: Config, FirstSet: Get<ValidatorSetId>> OneSessionHandler<T::AccountId>
	for XmssKeys<T, FirstSet>
{
	type Key = Public;

	fn on_genesis_session<'a, I: 'a>(_validators: I)
	where
		I: Iterator<Item = (&'a T::AccountId, Public)>,
	{
		assert!(FirstSet::get() >= 2, "genesis already announces set 1 with ECDSA keys");
	}

	fn on_new_session<'a, I: 'a>(_changed: bool, validators: I, queued: I)
	where
		I: Iterator<Item = (&'a T::AccountId, Public)>,
	{
		// `pallet_beefy` drops the validators above its `MaxAuthorities`.
		let root = |keys: I, len: u32| {
			binary_merkle_tree::merkle_root::<<T as pallet_mmr::Config>::Hashing, _>(
				keys.take(len as usize).map(|(_, key)| key.0),
			)
			.into()
		};
		BeefyAuthorities::<T>::mutate(|set| {
			if set.id >= FirstSet::get() {
				set.keyset_commitment = root(validators, set.len);
			}
		});
		BeefyNextAuthorities::<T>::mutate(|set| {
			if set.id >= FirstSet::get() {
				set.keyset_commitment = root(queued, set.len);
			}
		});
	}

	fn on_disabled(_: u32) {}
}
