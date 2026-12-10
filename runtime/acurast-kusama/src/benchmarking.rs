use frame_benchmarking::{account, define_benchmarks};
use frame_support::{
	assert_ok,
	traits::{tokens::currency::Currency, Get, Hooks},
};
use frame_system::{pallet_prelude::BlockNumberFor, RawOrigin};
use pallet_acurast_compute::ComputeCommitment;
use sp_core::crypto::UncheckedFrom;
use sp_runtime::{FixedU128, Perbill, Perquintill};
use sp_std::{vec, vec::Vec};

use acurast_runtime_common::types::{ExtraFor, Signature};
use pallet_acurast::{
	AdvertisementHandler, Attestation, AttestationValidity, BoundedAttestationContent,
	BoundedDeviceAttestation, BoundedDeviceAttestationDeviceOSInformation,
	BoundedDeviceAttestationKeyUsageProperties, BoundedDeviceAttestationNonce, ComputeHooks, JobId,
	JobModules, MultiOrigin, PoolId, StoredAttestation, StoredJobRegistration,
};
use pallet_acurast_marketplace::{
	Advertisement, AssignedProcessors, Assignment, AssignmentStrategy, ExecutionSpecifier,
	JobRequirements, NextReportIndex, PlannedExecution, Pricing, SchedulingWindow, StoredMatches,
	SLA,
};

use crate::{
	AcurastCompute, AcurastMarketplace, AcurastP2p, AcurastProcessorManager, Balance, Balances,
	BundleId, Runtime, RuntimeOrigin,
};

define_benchmarks!(
	[frame_system, SystemBench::<Runtime>]
	[frame_system_extensions, SystemExtensionsBench::<Runtime>]
	[pallet_balances, Balances]
	[pallet_transaction_payment, TransactionPayment]
	[pallet_session, SessionBench::<Runtime>]
	[pallet_timestamp, Timestamp]
	// [pallet_verify_signature, VerifySignature]
	[pallet_collator_selection, CollatorSelection]
	[pallet_message_queue, MessageQueue]
	[cumulus_pallet_parachain_system, ParachainSystem]
	[cumulus_pallet_xcmp_queue, XcmpQueue]
	[cumulus_pallet_weight_reclaim, WeightReclaim]
	[pallet_scheduler, Scheduler]
	[pallet_preimage, Preimage]
	[pallet_multisig, Multisig]
	[pallet_utility, Utility]
	[pallet_proxy, Proxy]
	[pallet_vesting, Vesting]
	[pallet_referenda, Referenda]
	[pallet_conviction_voting, ConvictionVoting]
	[pallet_treasury, Treasury]
	[pallet_collective, Council]
	[pallet_membership, CouncilMembership]
	[pallet_treasury, OperationFunds]
	[pallet_treasury, LiquidityFunds]
	[pallet_treasury, ExtraFunds]
	[pallet_xcm, pallet_xcm::benchmarking::Pallet::<Runtime>]
	[pallet_acurast, Acurast]
	[pallet_acurast_processor_manager, AcurastProcessorManager]
	[pallet_acurast_processor_manager::onboarding::extension, pallet_acurast_processor_manager::onboarding::extension::benchmarking::Pallet::<Runtime>]
	[pallet_acurast_marketplace, AcurastMarketplace]
	[pallet_acurast_compute, AcurastCompute]
	[pallet_acurast_hyperdrive_ibc, AcurastHyperdriveIbc]
	[pallet_acurast_hyperdrive_token, AcurastHyperdriveToken]
	[pallet_acurast_candidate_preselection, AcurastCandidatePreselection]
	[pallet_acurast_domains, AcurastDomains]
	[pallet_acurast_token_conversion, AcurastTokenConversion]
	[pallet_acurast_token_claim, AcurastTokenClaim]
	[pallet_acurast_p2p, AcurastP2p]
);

// The benchmark endows its own caller and the default `setup_benchmark_environment` is a
// no-op, so nothing extra is needed here.
impl pallet_transaction_payment::BenchmarkConfig for Runtime {}

impl pallet_xcm::benchmarking::Config for Runtime {
	// `()`/`()`: no existential deposit or delivery price, matching `ParentAsUmp<_, (), ()>`.
	type DeliveryHelper =
		cumulus_primitives_utility::ToParentDeliveryHelper<crate::xcm_config::XcmConfig, (), ()>;

	fn reachable_dest() -> Option<xcm::latest::Location> {
		Some(xcm::latest::Parent.into())
	}

	fn reserve_transferable_asset_and_dest() -> Option<(xcm::latest::Asset, xcm::latest::Location)>
	{
		acurast_runtime_common::benchmarking::xcm_reserve_transferable_asset_and_dest::<Runtime>()
	}

	fn set_up_complex_asset_transfer(
	) -> Option<(xcm::latest::Assets, u32, xcm::latest::Location, sp_std::boxed::Box<dyn FnOnce()>)>
	{
		acurast_runtime_common::benchmarking::xcm_set_up_complex_asset_transfer::<Runtime>()
	}

	fn get_asset() -> xcm::latest::Asset {
		acurast_runtime_common::benchmarking::xcm_get_asset::<Runtime>()
	}
}

fn create_funded_user(
	string: &'static str,
	n: u32,
	amount: Balance,
) -> <Runtime as frame_system::Config>::AccountId {
	const SEED: u32 = 0;
	let user = account(string, n, SEED);
	Balances::make_free_balance_be(&user, amount);
	let _ = Balances::issue(amount);
	user
}

pub struct AcurastBenchmarkHelper;
impl pallet_acurast::BenchmarkHelper<Runtime> for AcurastBenchmarkHelper {
	fn registration_extra(instant_match: bool) -> ExtraFor<Runtime> {
		setup_pools();
		let processor = Self::funded_account(0);
		let ad = Advertisement {
			pricing: Pricing {
				fee_per_millisecond: 1,
				fee_per_storage_byte: 1,
				base_fee_per_execution: 1,
				scheduling_window: SchedulingWindow::End(4133977199000),
			},
			allowed_consumers: None,
			storage_capacity: 100_000,
			max_memory: 100_000,
			network_request_quota: 100,
			available_modules: JobModules::default(),
		};
		assert_ok!(<AcurastMarketplace as AdvertisementHandler<_, _, _>>::advertise_for(
			&processor, ad
		));
		AcurastCompute::commit(&processor, &(processor.clone(), 1), &Self::min_metrics());
		ExtraFor::<Runtime> {
			requirements: JobRequirements {
				slots: 1,
				reward: 2_000_000_000,
				min_reputation: None,
				assignment_strategy: AssignmentStrategy::Single(if instant_match {
					Some(
						vec![PlannedExecution { source: processor, start_delay: 0 }]
							.try_into()
							.unwrap(),
					)
				} else {
					None
				}),
				processor_version: None,
				runtime: pallet_acurast_marketplace::Runtime::NodeJS,
			},
		}
	}

	fn funded_account(index: u32) -> <Runtime as frame_system::Config>::AccountId {
		create_funded_user("pallet_acurast", index, 1 << 60)
	}

	fn min_metrics() -> pallet_acurast::Metrics {
		(1..=AcurastCompute::last_metric_pool_id())
			.map(|pool_id| (pool_id, 1, 2))
			.collect::<Vec<_>>()
			.try_into()
			.expect("pool count is bounded by MaxPools, which fits METRICS_MAX_LENGTH; qed")
	}

	fn setup_invalid_processor(processor: &<Runtime as frame_system::Config>::AccountId) {
		<Self as pallet_acurast_processor_manager::BenchmarkHelper<Runtime>>::setup_unpaired_cleanup(
			processor,
		);
	}
}

fn setup_pools() {
	// `MaxPools` differs per runtime: 4 on mainnet, 6 on kusama and rococo. Create only as many
	// of the fixed names as the runtime allows, and skip any that a previous call in the same
	// setup already created.
	const POOL_NAMES: [pallet_acurast_compute::MetricPoolName; 6] = [
		*b"v1_cpu_single_core______",
		*b"v1_cpu_multi_core_______",
		*b"v1_ram_total____________",
		*b"v1_ram_speed____________",
		*b"v1_storage_avail________",
		*b"v1_storage_speed________",
	];
	let max_pools =
		<<Runtime as pallet_acurast_compute::Config>::MaxPools as Get<u32>>::get() as usize;
	for name in POOL_NAMES.iter().take(max_pools) {
		if AcurastCompute::metric_pool_lookup(name).is_some() {
			continue;
		}
		assert_ok!(AcurastCompute::create_pool(
			RawOrigin::Root.into(),
			*name,
			Perquintill::from_percent(15),
			vec![].try_into().unwrap(),
		));
	}
}

impl pallet_acurast_marketplace::BenchmarkHelper<Runtime> for AcurastBenchmarkHelper {
	fn registration_extra(
		r: pallet_acurast_marketplace::JobRequirementsFor<Runtime>,
	) -> <Runtime as pallet_acurast_marketplace::Config>::RegistrationExtra {
		ExtraFor::<Runtime> { requirements: r }
	}

	fn funded_account(
		index: u32,
		amount: <Runtime as pallet_acurast_marketplace::Config>::Balance,
	) -> <Runtime as frame_system::Config>::AccountId {
		create_funded_user("pallet_acurast_marketplace", index, amount)
	}

	fn remove_job_registration(job_id: &JobId<<Runtime as frame_system::Config>::AccountId>) {
		<StoredJobRegistration<Runtime>>::remove(&job_id.0, job_id.1);
	}
}

impl pallet_acurast_processor_manager::BenchmarkHelper<Runtime> for AcurastBenchmarkHelper {
	fn dummy_proof() -> <Runtime as pallet_acurast_processor_manager::Config>::Proof {
		// schnorrkel marker bit set so verification runs the full curve math
		let mut sig = [0u8; 64];
		sig[63] = 0x80;
		Signature::Sr25519(sp_core::sr25519::Signature::unchecked_from(sig))
	}

	fn advertisement() -> <Runtime as pallet_acurast_processor_manager::Config>::Advertisement {
		Advertisement {
			pricing: Pricing {
				fee_per_millisecond: 1,
				fee_per_storage_byte: 1,
				base_fee_per_execution: 1,
				scheduling_window: SchedulingWindow::End(4133977199000),
			},
			allowed_consumers: None,
			storage_capacity: 100_000,
			max_memory: 100_000,
			network_request_quota: 100,
			available_modules: JobModules::default(),
		}
	}

	fn funded_account(index: u32) -> <Runtime as frame_system::Config>::AccountId {
		create_funded_user("pallet_acurast", index, 1 << 60)
	}

	fn attest_account(account: &<Runtime as frame_system::Config>::AccountId) {
		let attestation = Attestation {
			cert_ids: Default::default(),
			content: BoundedAttestationContent::DeviceAttestation(BoundedDeviceAttestation {
				key_usage_properties: BoundedDeviceAttestationKeyUsageProperties {
					t4: None,
					t1200: None,
					t1201: None,
					t1202: None,
					t1203: None,
					t1204: Some(BundleId::get().to_vec().try_into().unwrap()),
					t5: None,
					t1206: None,
					t1207: None,
					t1209: None,
					t1210: None,
					t1211: None,
				},
				device_os_information: BoundedDeviceAttestationDeviceOSInformation {
					t1400: None,
					t1104: None,
					t1403: None,
					t1420: None,
					t1026: None,
					t1029: None,
				},
				nonce: BoundedDeviceAttestationNonce { nonce: None },
			}),
			validity: AttestationValidity { not_before: 0, not_after: u64::MAX },
		};
		<StoredAttestation<Runtime>>::insert(account, attestation);
	}

	fn max_compute_pools() -> u32 {
		<<Runtime as pallet_acurast_compute::Config>::MaxPools as Get<u32>>::get()
	}

	fn create_compute_pool() -> PoolId {
		let c = "abcdefghijklmnopqrstuvwxyz".as_bytes();
		let mut name = *b"cpu-ops-per-second______";
		name[23] = c[AcurastCompute::last_metric_pool_id() as usize];

		AcurastCompute::create_pool(
			RuntimeOrigin::root(),
			name,
			Perquintill::from_percent(1),
			Default::default(),
		)
		.expect("Expecting that pool creation always succeeds");
		AcurastCompute::last_metric_pool_id()
	}

	fn setup_compute_settings() {
		_ = AcurastCompute::enable_inflation(RuntimeOrigin::root());
	}

	fn commit(manager: &<Runtime as frame_system::Config>::AccountId) {
		let amount = Balances::free_balance(manager) / 2;
		let pool_ids = (1..=AcurastCompute::last_metric_pool_id()).collect::<Vec<_>>();
		let commitments = pool_ids
			.into_iter()
			.map(|pool_id| ComputeCommitment { pool_id, metric: FixedU128::from_rational(5, 1) })
			.collect::<Vec<_>>();
		AcurastCompute::offer_backing(RuntimeOrigin::signed(manager.clone()), manager.clone())
			.expect("offer backing success");
		AcurastCompute::accept_backing_offer(
			RuntimeOrigin::signed(manager.clone()),
			manager.clone(),
		)
		.expect("accpet backing offer success");
		AcurastCompute::commit_compute(
			RuntimeOrigin::signed(manager.clone()),
			amount,
			<Runtime as pallet_acurast_compute::Config>::MinCooldownPeriod::get(),
			commitments.try_into().expect("conversion to BoundedVec works"),
			Perbill::from_percent(1),
			false,
		)
		.expect("commit compute success");
	}

	fn pair_manager_and_processor(
		manager: &<Runtime as frame_system::Config>::AccountId,
		processor: &<Runtime as frame_system::Config>::AccountId,
	) {
		// `update_processor_pairings` only removes pairings, so pair through the pallet internals.
		let (manager_id, _) = AcurastProcessorManager::do_get_or_create_manager_id(manager)
			.expect("manager id creation success");
		AcurastProcessorManager::do_add_processor_manager_pairing(processor, manager_id)
			.expect("pairing success");
	}

	fn on_initialize(block_number: BlockNumberFor<Runtime>) {
		AcurastCompute::on_initialize(block_number);
	}
	fn warmup_period() -> BlockNumberFor<Runtime> {
		<Runtime as pallet_acurast_compute::Config>::WarmupPeriod::get()
	}

	fn epoch() -> BlockNumberFor<Runtime> {
		<Runtime as pallet_acurast_compute::Config>::Epoch::get()
	}

	fn setup_unpaired_cleanup(processor: &<Runtime as frame_system::Config>::AccountId) {
		// `Config::OnProcessorUnpaired` is `(Acurast, AcurastCompute, AcurastMarketplace,
		// AcurastP2p)`: fill everything the four hooks remove, so unpairing measures their worst
		// case.
		Self::attest_account(processor);
		AcurastProcessorManager::benchmark_fill_processor_data(processor, Self::dummy_proof());
		AcurastP2p::benchmark_fill_endpoints(processor);

		pallet_acurast_compute::Processors::<Runtime>::insert(
			processor,
			pallet_acurast_compute::ProcessorState::initial(0, 0),
		);
		// the compute hook also clears up to `MaxPools` metric rows
		AcurastCompute::benchmark_fill_metrics(processor);

		<AcurastMarketplace as AdvertisementHandler<_, _, _>>::advertise_for(
			processor,
			Self::advertisement(),
		)
		.expect("advertisement storage success");
		// the marketplace hook clears up to `MaxMatchesPerProcessor` matches
		let max_matches =
			<Runtime as pallet_acurast_marketplace::Config>::MaxMatchesPerProcessor::get();
		for i in 0..max_matches {
			let job_id: JobId<<Runtime as frame_system::Config>::AccountId> =
				(MultiOrigin::Acurast(processor.clone()), i as u128);
			StoredMatches::<Runtime>::insert(
				processor,
				job_id.clone(),
				Assignment {
					slot: 0,
					start_delay: 0,
					fee_per_execution: 0u64.into(),
					acknowledged: true,
					sla: SLA { total: 1, met: 0 },
					pub_keys: Default::default(),
					execution: ExecutionSpecifier::All,
				},
			);
			AssignedProcessors::<Runtime>::insert(&job_id, processor, ());
			NextReportIndex::<Runtime>::insert(&job_id, processor, 0);
		}
	}

	fn setup_rkp_takeover(
	) -> (<Runtime as frame_system::Config>::AccountId, pallet_acurast::AttestationChain) {
		pallet_acurast::benchmarking::setup_rkp_takeover::<Runtime>()
	}
}

impl pallet_acurast_token_claim::BenchmarkHelper<Runtime> for AcurastBenchmarkHelper {
	fn dummy_signature() -> <Runtime as pallet_acurast_token_claim::Config>::Signature {
		// schnorrkel marker bit set so verification runs the full curve math
		let mut sig = [0u8; 64];
		sig[63] = 0x80;
		Signature::Sr25519(sp_core::sr25519::Signature::unchecked_from(sig))
	}
}

impl pallet_acurast_p2p::BenchmarkHelper<Runtime> for AcurastBenchmarkHelper {
	fn funded_account(index: u32) -> <Runtime as frame_system::Config>::AccountId {
		create_funded_user("pallet_acurast_p2p", index, 1 << 60)
	}

	fn setup_processor(who: &<Runtime as frame_system::Config>::AccountId) {
		<Self as pallet_acurast_processor_manager::BenchmarkHelper<Runtime>>::attest_account(who);
	}
}
