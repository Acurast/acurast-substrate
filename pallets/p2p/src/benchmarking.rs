use acurast_p2p_proto::hash::register_proof_message;
use frame_benchmarking::v2::*;
use frame_support::{
	sp_runtime::traits::{Bounded, Zero},
	traits::{EnsureOrigin, Get},
	BoundedVec,
};
use frame_system::{pallet_prelude::BlockNumberFor, RawOrigin};
use parity_scale_codec::Encode;
use sp_core::crypto::KeyTypeId;
use sp_std::{vec, vec::Vec};

use super::*;
use crate::Pallet as P2p;

/// Keystore key type of the endpoint keys generated for the benchmarks.
const BENCH_KEY_TYPE: KeyTypeId = KeyTypeId(*b"p2pb");

/// Hooks the runtime provides so that the benchmarks can set up the state of other pallets.
pub trait BenchmarkHelper<T: Config> {
	/// An account with enough free balance for the endpoint deposits.
	fn funded_account(index: u32) -> T::AccountId;
	/// Makes `who` an attested processor.
	fn setup_processor(who: &T::AccountId);
}

/// A new endpoint and a valid registration proof of it for `who`.
fn endpoint_and_proof<T: Config>(who: &T::AccountId, index: u32) -> (EndpointId, [u8; 64]) {
	let seed = alloc::format!("//p2p-bench-{index}").into_bytes();
	let public = sp_io::crypto::ed25519_generate(BENCH_KEY_TYPE, Some(seed));
	let genesis = frame_system::Pallet::<T>::block_hash(BlockNumberFor::<T>::zero());
	let genesis: [u8; 32] = genesis.as_ref().try_into().expect("block hashes have 32 bytes");
	let message = register_proof_message(&genesis, &who.encode());
	let signature = sp_io::crypto::ed25519_sign(BENCH_KEY_TYPE, &public, &message)
		.expect("the key was just generated in the keystore");
	(public.0, signature.0)
}

/// Registers a new endpoint for `who` and returns it.
fn register<T: Config>(who: &T::AccountId, index: u32) -> EndpointId {
	let (id, proof) = endpoint_and_proof::<T>(who, index);
	P2p::<T>::register_endpoint(RawOrigin::Signed(who.clone()).into(), id, proof)
		.expect("registration is valid");
	id
}

fn relay_node<T: Config>() -> RelayNode<T::AccountId> {
	let url = vec![b'a'; MAX_RELAY_URL_LEN as usize - 8];
	RelayNode {
		url: [b"https://".as_slice(), &url].concat().try_into().expect("fits the bound"),
		quic_port: Some(7842),
		country: 756,
		operator: T::BenchmarkHelper::funded_account(0),
	}
}

#[benchmarks]
mod benchmarks {
	use super::*;

	/// Worst case: a processor registering while it still holds the maximum number of endpoints
	/// it registered with deposits before being attested; all of them are released.
	#[benchmark]
	fn register_endpoint() -> Result<(), BenchmarkError> {
		let who = T::BenchmarkHelper::funded_account(1);
		EndpointDeposit::<T>::put(BalanceOf::<T>::from(1u32));
		let max = T::MaxEndpointsPerAccount::get();
		for i in 0..max {
			register::<T>(&who, i);
		}
		T::BenchmarkHelper::setup_processor(&who);
		let (id, proof) = endpoint_and_proof::<T>(&who, max);

		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), id, proof);

		assert_eq!(Endpoints::<T>::get(&who).to_vec(), vec![id]);
		Ok(())
	}

	/// Worst case: the last of the maximum number of endpoints, with a deposit.
	#[benchmark]
	fn remove_endpoint() -> Result<(), BenchmarkError> {
		let who = T::BenchmarkHelper::funded_account(1);
		EndpointDeposit::<T>::put(BalanceOf::<T>::from(1u32));
		let max = T::MaxEndpointsPerAccount::get();
		let mut last = [0; 32];
		for i in 0..max {
			last = register::<T>(&who, i);
		}

		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), last);

		assert_eq!(EndpointOwner::<T>::get(last), None);
		Ok(())
	}

	/// `n` new relay nodes.
	#[benchmark]
	fn update_relay_nodes(
		n: Linear<1, { T::MaxRelayUpdates::get() }>,
	) -> Result<(), BenchmarkError> {
		let origin =
			T::UpdateOrigin::try_successful_origin().map_err(|_| BenchmarkError::Weightless)?;
		let updates: Vec<_> = (0..n)
			.map(|i| {
				let mut id = [0; 32];
				id[..4].copy_from_slice(&i.to_le_bytes());
				RelayNodeUpdate::Set { id, node: relay_node::<T>() }
			})
			.collect();
		let updates: BoundedVec<_, _> =
			updates.try_into().map_err(|_| BenchmarkError::Stop("too many updates"))?;

		#[extrinsic_call]
		_(origin as T::RuntimeOrigin, updates);

		assert_eq!(RelayNodeCount::<T>::get(), n);
		Ok(())
	}

	#[benchmark]
	fn set_endpoint_deposit() -> Result<(), BenchmarkError> {
		let origin =
			T::UpdateOrigin::try_successful_origin().map_err(|_| BenchmarkError::Weightless)?;
		let amount = BalanceOf::<T>::max_value();

		#[extrinsic_call]
		_(origin as T::RuntimeOrigin, Some(amount));

		assert_eq!(EndpointDeposit::<T>::get(), Some(amount));
		Ok(())
	}

	impl_benchmark_test_suite!(P2p, crate::mock::new_test_ext(), crate::mock::Test);
}
