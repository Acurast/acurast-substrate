use sp_core::ConstU32;

use acurast_runtime_common::types::AccountId;
use pallet_acurast::ManagerIdProvider;
use pallet_acurast_p2p::ManagerInfoProvider;

use crate::{
	pallets::pallet_acurast_processor_manager_config::AcurastManagerIdProvider, Balances,
	EnsureCouncilOrRoot, Runtime,
};

impl pallet_acurast_p2p::Config for Runtime {
	type Currency = Balances;
	type MaxEndpointsPerAccount = ConstU32<8>;
	type MaxRelayNodes = ConstU32<64>;
	type MaxRelayUpdates = ConstU32<16>;
	type UpdateOrigin = EnsureCouncilOrRoot;
	type ProcessorInfo = acurast_runtime_common::p2p::AttestedProcessors<Self>;
	type ManagerInfo = AcurastP2pManagerInfo;
	type WeightInfo = acurast_runtime_common::weight::pallet_acurast_p2p::WeightInfo<Self>;
	#[cfg(feature = "runtime-benchmarks")]
	type BenchmarkHelper = crate::benchmarking::AcurastBenchmarkHelper;
}

pub struct AcurastP2pManagerInfo;
impl ManagerInfoProvider<AccountId> for AcurastP2pManagerInfo {
	fn is_manager(who: &AccountId) -> bool {
		AcurastManagerIdProvider::manager_id_for(who).is_ok()
	}
}
