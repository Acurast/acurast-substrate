use frame_support::weights::Weight;

/// Information about processors that the pallet needs from the rest of the runtime.
pub trait ProcessorInfoProvider<AccountId> {
	/// Whether `who` is a processor with a valid attestation.
	fn is_attested_processor(who: &AccountId) -> bool;
}

/// Information about managers that the pallet needs from the rest of the runtime.
pub trait ManagerInfoProvider<AccountId> {
	/// Whether `who` owns a manager id.
	fn is_manager(who: &AccountId) -> bool;
}

/// Weight functions needed for pallet_acurast_p2p.
pub trait WeightInfo {
	fn register_endpoint() -> Weight;
	fn remove_endpoint() -> Weight;
	fn update_relay_nodes(n: u32) -> Weight;
	fn set_endpoint_deposit() -> Weight;
}

impl WeightInfo for () {
	fn register_endpoint() -> Weight {
		Weight::from_parts(10_000, 0)
	}

	fn remove_endpoint() -> Weight {
		Weight::from_parts(10_000, 0)
	}

	fn update_relay_nodes(n: u32) -> Weight {
		Weight::from_parts(10_000 * n as u64, 0)
	}

	fn set_endpoint_deposit() -> Weight {
		Weight::from_parts(10_000, 0)
	}
}
