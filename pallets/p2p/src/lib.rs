#![cfg_attr(not(feature = "std"), no_std)]

//! On-chain registry of the Acurast P2P layer: the endpoint keys of accounts and the relay nodes.

extern crate alloc;

#[cfg(feature = "runtime-benchmarks")]
mod benchmarking;
#[cfg(test)]
mod mock;
pub mod runtime_api;
#[cfg(test)]
mod tests;
mod traits;
mod types;

#[cfg(feature = "runtime-benchmarks")]
pub use benchmarking::BenchmarkHelper;
pub use pallet::*;
pub use traits::*;
pub use types::*;

#[frame_support::pallet]
pub mod pallet {
	use acurast_p2p_proto::hash::register_proof_message;
	use frame_support::{pallet_prelude::*, traits::ReservableCurrency};
	use frame_system::pallet_prelude::*;
	use parity_scale_codec::Encode;
	use sp_core::ed25519;
	use sp_runtime::traits::Zero;
	use sp_std::vec::Vec;

	use crate::{traits::*, types::*};

	#[pallet::config]
	pub trait Config: frame_system::Config {
		/// Currency used for the deposit of non-processor endpoint registrations.
		type Currency: ReservableCurrency<Self::AccountId>;
		/// Maximum number of endpoints an account can register.
		#[pallet::constant]
		type MaxEndpointsPerAccount: Get<u32>;
		/// Maximum number of relay nodes.
		#[pallet::constant]
		type MaxRelayNodes: Get<u32>;
		/// Maximum number of relay node changes in one `update_relay_nodes` call.
		#[pallet::constant]
		type MaxRelayUpdates: Get<u32>;
		/// Origin allowed to change the relay nodes.
		type UpdateOrigin: EnsureOrigin<Self::RuntimeOrigin>;
		/// Tells whether an account is an attested processor.
		type ProcessorInfo: ProcessorInfoProvider<Self::AccountId>;
		/// Tells whether an account is a manager.
		type ManagerInfo: ManagerInfoProvider<Self::AccountId>;
		type WeightInfo: WeightInfo;

		#[cfg(feature = "runtime-benchmarks")]
		type BenchmarkHelper: crate::BenchmarkHelper<Self>;
	}

	pub(crate) const STORAGE_VERSION: StorageVersion = StorageVersion::new(1);

	#[pallet::pallet]
	#[pallet::storage_version(STORAGE_VERSION)]
	pub struct Pallet<T>(_);

	/// Endpoints registered by each account.
	#[pallet::storage]
	pub type Endpoints<T: Config> = StorageMap<
		_,
		Blake2_128Concat,
		T::AccountId,
		BoundedVec<EndpointId, T::MaxEndpointsPerAccount>,
		ValueQuery,
	>;

	/// Owner of each registered endpoint; the reverse index of [`Endpoints`].
	#[pallet::storage]
	pub type EndpointOwner<T: Config> = StorageMap<_, Blake2_128Concat, EndpointId, T::AccountId>;

	/// Deposit reserved for each endpoint, kept so that removal unreserves exactly what was
	/// reserved even if [`EndpointDeposit`] changed in between. Present, possibly zero, for every
	/// endpoint registered by an account that was not a processor; absent for processor
	/// endpoints, which is how processor cleanup tells them apart.
	#[pallet::storage]
	pub type EndpointReserve<T: Config> = StorageMap<_, Blake2_128Concat, EndpointId, BalanceOf<T>>;

	/// Relay nodes, keyed by their endpoint. A relay endpoint cannot also be registered in
	/// [`Endpoints`], and vice versa.
	#[pallet::storage]
	pub type RelayNodes<T: Config> =
		StorageMap<_, Blake2_128Concat, EndpointId, RelayNode<T::AccountId>>;

	/// Number of entries in [`RelayNodes`].
	#[pallet::storage]
	pub type RelayNodeCount<T: Config> = StorageValue<_, u32, ValueQuery>;

	/// Deposit reserved for each endpoint registered by an account that is not a processor. While
	/// unset, only processors can register endpoints.
	#[pallet::storage]
	pub type EndpointDeposit<T: Config> = StorageValue<_, BalanceOf<T>, OptionQuery>;

	#[pallet::event]
	pub enum Event<T: Config> {
		/// `who` registered the endpoint `id`.
		EndpointRegistered { who: T::AccountId, id: EndpointId },
		/// The endpoint `id` of `who` was removed.
		EndpointRemoved { who: T::AccountId, id: EndpointId },
		/// The relay nodes `ids` were set or removed.
		RelayNodesUpdated { ids: BoundedVec<EndpointId, T::MaxRelayUpdates> },
		/// The deposit for new endpoint registrations changed; `None` closes registration to
		/// accounts that are not processors.
		EndpointDepositSet { amount: Option<BalanceOf<T>> },
	}

	#[pallet::error]
	pub enum Error<T> {
		/// The proof is not a valid signature of the endpoint key for this account and network.
		InvalidProof,
		/// The caller already registered this endpoint.
		AlreadyRegistered,
		/// The endpoint is registered by another account.
		OwnedByOtherAccount,
		/// The endpoint belongs to a relay node.
		EndpointIsRelay,
		/// The caller reached the maximum number of endpoints.
		TooManyEndpoints,
		/// The endpoint is not registered by the caller.
		NotEndpointOwner,
		/// The endpoint is registered by an account and cannot be used for a relay node.
		EndpointIsRegistered,
		/// The relay URL is not an ASCII `https://` URL.
		InvalidRelayUrl,
		/// The update would exceed `MaxRelayNodes`.
		TooManyRelayNodes,
		/// The relay node to remove does not exist.
		RelayNodeNotFound,
		/// Only processors can register endpoints until the endpoint deposit is set.
		RegistrationClosed,
	}

	#[pallet::call]
	impl<T: Config> Pallet<T> {
		/// Registers the endpoint `id` for the caller.
		///
		/// `proof` is the signature by the endpoint key over
		/// [`register_proof_message`]`(genesis_hash, SCALE(caller))`: it proves the caller holds the
		/// key, and cannot be replayed by another account or on another network.
		///
		/// A processor has a single endpoint: a new registration replaces the previous one and
		/// needs no deposit. Other accounts can register up to `MaxEndpointsPerAccount` endpoints,
		/// each reserving [`EndpointDeposit`], once it is set.
		#[pallet::call_index(0)]
		#[pallet::weight(T::WeightInfo::register_endpoint())]
		pub fn register_endpoint(
			origin: OriginFor<T>,
			id: EndpointId,
			proof: [u8; 64],
		) -> DispatchResult {
			let who = ensure_signed(origin)?;

			match EndpointOwner::<T>::get(id) {
				Some(owner) if owner == who => return Err(Error::<T>::AlreadyRegistered.into()),
				Some(_) => return Err(Error::<T>::OwnedByOtherAccount.into()),
				None => {},
			}
			ensure!(!RelayNodes::<T>::contains_key(id), Error::<T>::EndpointIsRelay);
			let deposit = if T::ProcessorInfo::is_attested_processor(&who) {
				None
			} else {
				Some(EndpointDeposit::<T>::get().ok_or(Error::<T>::RegistrationClosed)?)
			};
			ensure!(Self::is_valid_proof(&who, &id, &proof), Error::<T>::InvalidProof);

			if let Some(deposit) = deposit {
				Endpoints::<T>::try_mutate(&who, |endpoints| {
					endpoints.try_push(id).map_err(|_| Error::<T>::TooManyEndpoints)
				})?;
				if !deposit.is_zero() {
					T::Currency::reserve(&who, deposit)?;
				}
				EndpointReserve::<T>::insert(id, deposit);
			} else {
				for old in Endpoints::<T>::take(&who) {
					Self::release(&who, &old);
					Self::deposit_event(Event::EndpointRemoved { who: who.clone(), id: old });
				}
				Endpoints::<T>::insert(&who, BoundedVec::truncate_from(sp_std::vec![id]));
			}
			EndpointOwner::<T>::insert(id, &who);

			Self::deposit_event(Event::EndpointRegistered { who, id });
			Ok(())
		}

		/// Removes the endpoint `id` of the caller and unreserves its deposit.
		#[pallet::call_index(1)]
		#[pallet::weight(T::WeightInfo::remove_endpoint())]
		pub fn remove_endpoint(origin: OriginFor<T>, id: EndpointId) -> DispatchResult {
			let who = ensure_signed(origin)?;

			ensure!(
				EndpointOwner::<T>::get(id).as_ref() == Some(&who),
				Error::<T>::NotEndpointOwner
			);
			Endpoints::<T>::mutate_exists(&who, |endpoints| {
				if let Some(list) = endpoints {
					list.retain(|e| *e != id);
					if list.is_empty() {
						*endpoints = None;
					}
				}
			});
			Self::release(&who, &id);

			Self::deposit_event(Event::EndpointRemoved { who, id });
			Ok(())
		}

		/// Adds, replaces or removes relay nodes. The updates are applied in order and the call
		/// fails as a whole if any of them is invalid.
		#[pallet::call_index(2)]
		#[pallet::weight(T::WeightInfo::update_relay_nodes(updates.len() as u32))]
		pub fn update_relay_nodes(
			origin: OriginFor<T>,
			updates: BoundedVec<RelayNodeUpdate<T::AccountId>, T::MaxRelayUpdates>,
		) -> DispatchResult {
			T::UpdateOrigin::ensure_origin(origin)?;

			let ids = BoundedVec::truncate_from(
				updates
					.iter()
					.map(|update| match update {
						RelayNodeUpdate::Set { id, .. } | RelayNodeUpdate::Remove { id } => *id,
					})
					.collect(),
			);
			let mut count = RelayNodeCount::<T>::get();
			for update in updates {
				match update {
					RelayNodeUpdate::Set { id, node } => {
						ensure!(
							!EndpointOwner::<T>::contains_key(id),
							Error::<T>::EndpointIsRegistered
						);
						ensure!(is_valid_relay_url(&node.url), Error::<T>::InvalidRelayUrl);
						if !RelayNodes::<T>::contains_key(id) {
							count += 1;
						}
						RelayNodes::<T>::insert(id, node);
					},
					RelayNodeUpdate::Remove { id } => {
						ensure!(RelayNodes::<T>::take(id).is_some(), Error::<T>::RelayNodeNotFound);
						count -= 1;
					},
				}
			}
			ensure!(count <= T::MaxRelayNodes::get(), Error::<T>::TooManyRelayNodes);
			RelayNodeCount::<T>::put(count);

			Self::deposit_event(Event::RelayNodesUpdated { ids });
			Ok(())
		}

		/// Sets the deposit of future endpoint registrations by accounts that are not processors;
		/// `None` closes their registration. Existing deposits are unchanged.
		#[pallet::call_index(5)]
		#[pallet::weight(T::WeightInfo::set_endpoint_deposit())]
		pub fn set_endpoint_deposit(
			origin: OriginFor<T>,
			amount: Option<BalanceOf<T>>,
		) -> DispatchResult {
			T::UpdateOrigin::ensure_origin(origin)?;
			EndpointDeposit::<T>::set(amount);
			Self::deposit_event(Event::EndpointDepositSet { amount });
			Ok(())
		}
	}

	impl<T: Config> Pallet<T> {
		/// The endpoints the events of the current block removed, or may have, for
		/// [`crate::runtime_api::P2pApi::removed_endpoints`].
		pub fn removed_endpoints() -> Vec<EndpointId>
		where
			<T as frame_system::Config>::RuntimeEvent: TryInto<Event<T>>,
		{
			frame_system::Pallet::<T>::read_events_no_consensus()
				.filter_map(|record| record.event.try_into().ok())
				.flat_map(|event| Self::removed(&event))
				.collect()
		}

		/// The topic in `System::EventTopics` of the events that remove endpoints: a node calls
		/// [`crate::runtime_api::P2pApi::removed_endpoints`] only at blocks that have it.
		pub fn removal_topic() -> T::Hash {
			<T::Hashing as sp_runtime::traits::Hash>::hash(REMOVAL_TOPIC)
		}

		/// Deposits `event`, under [`Self::removal_topic`] if it removes endpoints.
		pub(super) fn deposit_event(event: Event<T>) {
			let topics = if Self::removed(&event).is_empty() {
				Vec::new()
			} else {
				sp_std::vec![Self::removal_topic()]
			};
			frame_system::Pallet::<T>::deposit_event_indexed(&topics, event.into());
		}

		/// The endpoints `event` removed, or may have.
		fn removed(event: &Event<T>) -> Vec<EndpointId> {
			match event {
				Event::EndpointRemoved { id, .. } => sp_std::vec![*id],
				Event::RelayNodesUpdated { ids } => ids.to_vec(),
				_ => Vec::new(),
			}
		}

		fn is_valid_proof(who: &T::AccountId, id: &EndpointId, proof: &[u8; 64]) -> bool {
			let genesis = frame_system::Pallet::<T>::block_hash(BlockNumberFor::<T>::zero());
			let Ok(genesis) = <[u8; 32]>::try_from(genesis.as_ref()) else {
				return false;
			};
			let message = register_proof_message(&genesis, &who.encode());
			sp_io::crypto::ed25519_verify(
				&ed25519::Signature::from_raw(*proof),
				&message,
				&ed25519::Public::from_raw(*id),
			)
		}

		/// Roles of the endpoint `id`, used by relays, the registry and processors to decide what
		/// the endpoint may do.
		pub fn roles(id: &EndpointId) -> Roles {
			let mut roles = Roles::empty();
			if RelayNodes::<T>::contains_key(id) {
				roles |= Roles::RELAY;
			}
			if let Some(owner) = EndpointOwner::<T>::get(id) {
				roles |= Roles::REGISTERED;
				if T::ProcessorInfo::is_attested_processor(&owner) {
					roles |= Roles::PROCESSOR;
				}
				if T::ManagerInfo::is_manager(&owner) {
					roles |= Roles::MANAGER;
				}
			}
			roles
		}

		/// All relay nodes.
		pub fn relay_nodes() -> Vec<(EndpointId, RelayNode<T::AccountId>)> {
			RelayNodes::<T>::iter().collect()
		}

		/// Groups jobs assigned to processors by the endpoints of those processors, as returned by
		/// `P2pApi::assignment_notices`. `assignments` pairs a processor with a SCALE-encoded job
		/// id; each endpoint gets at most `MAX_NOTICE_JOBS` jobs, and processors without endpoint
		/// none.
		pub fn assignment_notices(
			assignments: impl IntoIterator<Item = (T::AccountId, Vec<u8>)>,
		) -> Vec<(EndpointId, Vec<Vec<u8>>)> {
			let mut notices = alloc::collections::BTreeMap::<EndpointId, Vec<Vec<u8>>>::new();
			for (processor, job) in assignments {
				for endpoint in Endpoints::<T>::get(&processor) {
					let jobs = notices.entry(endpoint).or_default();
					if jobs.len() < acurast_p2p_proto::MAX_NOTICE_JOBS && !jobs.contains(&job) {
						jobs.push(job.clone());
					}
				}
			}
			notices.into_iter().collect()
		}

		/// Removes the endpoints that `who` registered as a processor; returns whether there were
		/// any. Endpoints it registered before becoming a processor keep their deposit and stay,
		/// so that anyone calling the cleanup of a non-processor account cannot remove them.
		pub(crate) fn remove_processor_endpoints(who: &T::AccountId) -> bool {
			let mut removed = Vec::new();
			Endpoints::<T>::mutate_exists(who, |endpoints| {
				let Some(list) = endpoints else { return };
				list.retain(|id| {
					let is_processor_endpoint = !EndpointReserve::<T>::contains_key(id);
					if is_processor_endpoint {
						removed.push(*id);
					}
					!is_processor_endpoint
				});
				if list.is_empty() {
					*endpoints = None;
				}
			});
			for id in &removed {
				EndpointOwner::<T>::remove(id);
				Self::deposit_event(Event::EndpointRemoved { who: who.clone(), id: *id });
			}
			!removed.is_empty()
		}

		/// Gives `who` `MaxEndpointsPerAccount` processor endpoints, more than a processor can
		/// register, as the worst case of [`Self::remove_processor_endpoints`].
		#[cfg(feature = "runtime-benchmarks")]
		pub fn benchmark_fill_endpoints(who: &T::AccountId) {
			let mut endpoints = BoundedVec::<EndpointId, T::MaxEndpointsPerAccount>::default();
			for index in 0..T::MaxEndpointsPerAccount::get() {
				let id = sp_io::hashing::blake2_256(&(b"p2p-bench", who, index).encode());
				let _ = endpoints.try_push(id);
				EndpointOwner::<T>::insert(id, who);
			}
			Endpoints::<T>::insert(who, endpoints);
		}

		/// Drops the owner entry of `id` and unreserves its deposit, if any. The caller removes
		/// `id` from [`Endpoints`].
		fn release(who: &T::AccountId, id: &EndpointId) {
			EndpointOwner::<T>::remove(id);
			if let Some(deposit) = EndpointReserve::<T>::take(id) {
				if !deposit.is_zero() {
					T::Currency::unreserve(who, deposit);
				}
			}
		}
	}

	/// Whether `url` is `https://host` or `https://host:port`, with a non-empty host name in
	/// printable ASCII and no user info, path, query or fragment.
	pub(crate) fn is_valid_relay_url(url: &[u8]) -> bool {
		let Some(rest) = url.strip_prefix(b"https://") else {
			return false;
		};
		let allowed = |b: &u8| b.is_ascii_graphic() && !matches!(b, b'/' | b'@' | b'?' | b'#');
		if !rest.iter().all(allowed) {
			return false;
		}
		let (host, port) = match rest.iter().position(|b| *b == b':') {
			Some(colon) => (&rest[..colon], Some(&rest[colon + 1..])),
			None => (rest, None),
		};
		let valid_port = |port: &[u8]| {
			core::str::from_utf8(port).is_ok_and(|port| {
				port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p > 0)
			})
		};
		!host.is_empty() && port.is_none_or(valid_port)
	}
}

/// An unpaired processor keeps no processor endpoint: its roles are gone, so the entries would
/// only take up storage.
impl<T: Config> acurast_common::OnProcessorUnpaired<T::AccountId> for Pallet<T> {
	fn processor_unpaired(processor: &T::AccountId, _former_manager: &T::AccountId) {
		Self::remove_processor_endpoints(processor);
	}
}

/// A processor whose attestation is no longer valid keeps no processor endpoint either.
impl<T: Config> acurast_common::OnProcessorInvalidated<T::AccountId> for Pallet<T> {
	fn processor_invalidated(processor: &T::AccountId) -> bool {
		Self::remove_processor_endpoints(processor)
	}
}

impl<T: Config> acurast_common::IsFundableCall<T::RuntimeCall> for Pallet<T>
where
	T::RuntimeCall: frame_support::traits::IsSubType<Call<T>>,
{
	/// The manager's onboarding funds (held for the fees of its processors, as for heartbeats)
	/// cover the registration first: a manager that funds its processors only that way has no
	/// free balance, and a new processor could not register otherwise.
	fn is_fundable_call(call: &T::RuntimeCall) -> bool {
		Self::is_manager_fundable_call(call)
	}

	/// A paired processor registers its endpoint before it has funds of its own, so its manager
	/// pays for the registration. The manager pays for every registration, also when the
	/// processor replaces its endpoint with a new key.
	fn is_manager_fundable_call(call: &T::RuntimeCall) -> bool {
		matches!(
			<T::RuntimeCall as frame_support::traits::IsSubType<Call<T>>>::is_sub_type(call),
			Some(Call::register_endpoint { .. })
		)
	}
}
