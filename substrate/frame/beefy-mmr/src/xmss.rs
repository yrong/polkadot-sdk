// SPDX-License-Identifier: Apache-2.0

//! Experimental move of the BEEFY authority root from ECDSA to leanXMSS keys.

use crate::{BeefyAuthorities, BeefyNextAuthorities, Config};
use core::marker::PhantomData;
use frame_support::{
	traits::{Get, OneSessionHandler},
	BoundedVec,
};
use sp_consensus_beefy::{xmss_crypto::Public, ValidatorSetId};
use sp_runtime::{traits::Convert, BoundToRuntimeAppPublic};

/// Session keys that let each validator move from ECDSA to leanXMSS from set `FirstSet` onwards. A
/// validator with a placeholder key keeps its ECDSA entry in the authority root.
///
/// List this after `pallet_beefy` in the session keys, because it reads the ECDSA keys and
/// overrides the roots that `pallet_beefy` sets.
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
		// `pallet_beefy` drops the validators above its `MaxAuthorities`, and so does the `zip`.
		let root = |keys: I, ecdsa: BoundedVec<T::BeefyId, T::MaxAuthorities>| {
			binary_merkle_tree::merkle_root::<<T as pallet_mmr::Config>::Hashing, _>(
				keys.zip(ecdsa).map(|((_, xmss), ecdsa)| {
					if xmss.is_placeholder() {
						T::BeefyAuthorityToMerkleLeaf::convert(ecdsa)
					} else {
						xmss.into()
					}
				}),
			)
			.into()
		};
		BeefyAuthorities::<T>::mutate(|set| {
			if set.id >= FirstSet::get() {
				set.keyset_commitment = root(validators, pallet_beefy::Authorities::<T>::get());
			}
		});
		BeefyNextAuthorities::<T>::mutate(|set| {
			if set.id >= FirstSet::get() {
				set.keyset_commitment = root(queued, pallet_beefy::NextAuthorities::<T>::get());
			}
		});
	}

	fn on_disabled(_: u32) {}
}
