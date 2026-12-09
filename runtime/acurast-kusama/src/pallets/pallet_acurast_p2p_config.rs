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

#[cfg(test)]
mod tests {
	use frame_support::BoundedVec;
	use pallet_acurast::{
		Attestation, AttestationSecurityLevel, AttestationValidity,
		BoundedAttestationApplicationId, BoundedAttestationContent, BoundedAttestationPackageInfo,
		BoundedAuthorizationList, BoundedKeyDescription, BoundedRootOfTrust, MultiOrigin,
		VerifiedBootState,
	};
	use pallet_acurast_marketplace::{Assignment, ExecutionSpecifier, SLA};
	use pallet_acurast_p2p::ProcessorInfoProvider;
	use parity_scale_codec::{Decode, Encode};
	use sp_runtime::BuildStorage;

	use super::*;
	use crate::{CorePackageName, CoreSignatureDigest, RuntimeEvent, System};

	fn new_test_ext() -> sp_io::TestExternalities {
		let storage = frame_system::GenesisConfig::<Runtime>::default().build_storage().unwrap();
		let mut ext = sp_io::TestExternalities::new(storage);
		ext.execute_with(|| System::set_block_number(1));
		ext
	}

	fn account(seed: u8) -> AccountId {
		AccountId::new([seed; 32])
	}

	/// An attestation of the Canary core app, valid until `not_after`.
	fn attestation(not_after: u64) -> Attestation {
		let mut tee_enforced = BoundedAuthorizationList::decode(&mut &[0u8; 64][..]).unwrap();
		tee_enforced.root_of_trust = Some(BoundedRootOfTrust {
			verified_boot_key: Default::default(),
			device_locked: true,
			verified_boot_state: VerifiedBootState::Verified,
			verified_boot_hash: None,
		});
		tee_enforced.attestation_application_id = Some(BoundedAttestationApplicationId {
			package_infos: vec![BoundedAttestationPackageInfo {
				package_name: CorePackageName::get().to_vec().try_into().unwrap(),
				version: 1,
			}]
			.try_into()
			.unwrap(),
			signature_digests: vec![CoreSignatureDigest::get().to_vec().try_into().unwrap()]
				.try_into()
				.unwrap(),
		});
		Attestation {
			cert_ids: Default::default(),
			content: BoundedAttestationContent::KeyDescription(BoundedKeyDescription {
				attestation_security_level: AttestationSecurityLevel::TrustedEnvironemnt,
				key_mint_security_level: AttestationSecurityLevel::TrustedEnvironemnt,
				software_enforced: tee_enforced.clone(),
				tee_enforced,
			}),
			validity: AttestationValidity { not_before: 0, not_after },
		}
	}

	#[test]
	fn a_processor_with_an_expired_attestation_stays_a_processor() {
		new_test_ext().execute_with(|| {
			let processor = account(1);
			assert!(!AttestedProcessors::is_attested_processor(&processor));

			pallet_acurast::StoredAttestation::<Runtime>::insert(&processor, attestation(1_000));
			pallet_timestamp::Now::<Runtime>::put(2_000);

			assert!(AttestedProcessors::is_attested_processor(&processor));
		});
	}

	type AttestedProcessors = acurast_runtime_common::p2p::AttestedProcessors<Runtime>;

	#[test]
	fn assignment_notices_skip_processors_that_already_acknowledged() {
		new_test_ext().execute_with(|| {
			let job_id = (MultiOrigin::Acurast(account(9)), 1u128);
			let assign = |seed: u8, acknowledged: bool| {
				let processor = account(seed);
				pallet_acurast_marketplace::AssignedProcessors::<Runtime>::insert(
					&job_id,
					&processor,
					(),
				);
				pallet_acurast_marketplace::StoredMatches::<Runtime>::insert(
					&processor,
					&job_id,
					Assignment {
						slot: seed,
						start_delay: 0,
						fee_per_execution: 0,
						acknowledged,
						sla: SLA { total: 1, met: 0 },
						pub_keys: BoundedVec::default(),
						execution: ExecutionSpecifier::Index(seed.into()),
					},
				);
				pallet_acurast_p2p::Endpoints::<Runtime>::insert(
					&processor,
					BoundedVec::truncate_from(vec![[seed; 32]]),
				);
			};
			// Matched for an earlier execution and acknowledged; matched in this block.
			assign(1, true);
			assign(2, false);
			System::deposit_event(RuntimeEvent::AcurastMarketplace(
				pallet_acurast_marketplace::Event::JobExecutionMatchedV2(job_id.clone()),
			));

			assert_eq!(
				acurast_runtime_common::p2p::assignment_notices::<Runtime>(),
				vec![([2; 32], vec![job_id.encode()])]
			);
		});
	}
}
