use frame_support::{
	assert_err, assert_err_ignore_postinfo, assert_ok,
	sp_runtime::{
		bounded_vec,
		traits::{Hash, Scale},
		Permill, Perquintill,
	},
	traits::{Hooks, TypedGet},
	BoundedVec,
};

use hex_literal::hex;
use pallet_acurast::{
	utils::validate_and_extract_attestation, Attestation, ComputeHooks, JobModules,
	JobRegistrationFor, ManagerLookup, MultiOrigin, Schedule,
};
use pallet_acurast_compute::{MetricPool, ProvisionalBuffer, SlidingBuffer};
use parity_scale_codec::Encode;
use reputation::{BetaReputation, ReputationEngine};
use sp_core::H256;

use crate::{
	mock::*, payments::JobBudget, stub::*, AdvertisementRestriction, Assignment,
	AssignmentStrategy, Config, Error, ExecutionMatch, ExecutionResult, ExecutionSpecifier,
	FeeManager, JobRequirements, JobStatus, Match, PlannedExecution, PlannedExecutions, PubKeys,
	RegistrationExtra, Runtime, SLA,
};
use acurast_common::{AdvertisementHandler, IsFundableCall, JobModule, OnProcessorUnpaired};

/// Job is not assigned and gets deregistered successfully.
#[test]
fn test_valid_deregister() {
	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		// the schedule's `start_time` must be within `MaxStartWindow` of the current time
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), 1_671_800_100_000));

		let initial_job_id = Acurast::job_id_sequence();

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));
		assert_eq!(12_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(
				MultiOrigin::Acurast(alice_account_id()),
				initial_job_id + 1
			)
		);

		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1,));

		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));

		// the remaining budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));
		assert!(!crate::JobBudgets::<Test>::contains_key(&job_id1));

		assert_eq!(
			events(),
			[
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_deregister_on_matched_job() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));
		assert_eq!(Balances::free_balance(alice_account_id()), 76_000_000);

		assert_eq!(24_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);
		crate::JobMatcher::<Test>::insert(&job_id1, bob_account_id());
		crate::NextReportIndex::<Test>::insert(&job_id1, processor_account_id(), 0);

		let info =
			Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1).unwrap();
		assert_eq!(
			info.actual_weight,
			Some(
				<pallet_acurast::weights::WeightInfo<Test> as pallet_acurast::WeightInfo>::deregister(0)
					+ <crate::weights::WeightInfo<Test> as crate::WeightInfo>::deregister_hook(1, 1)
			)
		);
		assert!(!crate::JobMatcher::<Test>::contains_key(&job_id1));
		assert!(!crate::NextReportIndex::<Test>::contains_key(&job_id1, processor_account_id()));
		// The amount should have been refunded
		assert_eq!(Balances::free_balance(alice_account_id()), 100_000_000);

		// Job got removed after the deregister call
		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));

		// the full budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));

		assert_eq!(
			events(),
			[
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_2_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 24_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: 24_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_deregister_on_assigned_job() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		let _ = Balances::force_set_balance(RuntimeOrigin::root(), alice_account_id(), 100_000_000);

		let consumer_initial_balance = 100_000_000u128;
		let processor_initial_balance = 10_000_000u128;
		let pallet_initial_balance = 10_000_000u128;

		assert_eq!(Balances::free_balance(alice_account_id()), consumer_initial_balance);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(processor_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(pallet_acurast_acount()), pallet_initial_balance);
		assert_eq!(Balances::free_balance(pallet_fees_account()), pallet_initial_balance);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));

		assert_eq!(24_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			PubKeys::default(),
		));
		let assignment =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()).unwrap();
		let total_reward = registration1.extra.requirements.reward
			* (registration1.extra.requirements.slots as u128)
			* (registration1.schedule.execution_count() as u128);
		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance - total_reward
		);
		// assert_eq!(Balances::free_balance(&alice_account_id()), 76_000_000);
		assert_eq!(Balances::free_balance(processor_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);

		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));
		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance - assignment.fee_per_execution
		);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);

		// Job got removed after the deregister call
		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));

		// the full budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));

		assert_eq!(
			events(),
			[
				RuntimeEvent::Balances(pallet_balances::Event::BalanceSet {
					who: alice_account_id(),
					free: 100_000_000
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_2_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: total_reward
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: assignment.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt {
					amount: assignment.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: total_reward - assignment.fee_per_execution
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_deregister_on_assigned_job_for_competing() {
	let now: u64 = 1_671_800_400_000 - <Test as Config>::MatchingCompetingDueDelta::get();

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Competing,
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		let _ = Balances::force_set_balance(RuntimeOrigin::root(), alice_account_id(), 100_000_000);

		let consumer_initial_balance = 100_000_000u128;
		let processor_initial_balance = 10_000_000u128;
		let pallet_initial_balance = 10_000_000u128;

		assert_eq!(Balances::free_balance(alice_account_id()), consumer_initial_balance);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(processor_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(pallet_acurast_acount()), pallet_initial_balance);
		assert_eq!(Balances::free_balance(pallet_fees_account()), pallet_initial_balance);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));

		assert_eq!(24_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			vec![ExecutionMatch {
				job_id: job_id1.clone(),
				execution_index: 0,
				sources: vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				]
				.try_into()
				.unwrap(),
			}]
			.try_into()
			.unwrap(),
		));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			0,
			PubKeys::default(),
		));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_2_account_id()),
			job_id1.clone(),
			0,
			PubKeys::default(),
		));
		let assignment1 =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()).unwrap();
		let assignment2 =
			AcurastMarketplace::stored_matches(processor_2_account_id(), job_id1.clone()).unwrap();
		let total_reward = registration1.extra.requirements.reward
			* (registration1.extra.requirements.slots as u128)
			* (registration1.schedule.execution_count() as u128);
		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance - total_reward
		);
		assert_eq!(Balances::free_balance(processor_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);

		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));

		let fee_percentage = FeeManagerImpl::get_fee_percentage();

		let matcher_percentage = FeeManagerImpl::get_matcher_percentage();
		let matcher_payout_1 = matcher_percentage
			.mul_floor(registration1.extra.requirements.reward - assignment1.fee_per_execution);
		let matcher_payout_2 = matcher_percentage
			.mul_floor(registration1.extra.requirements.reward - assignment2.fee_per_execution);
		let matcher_payout = matcher_payout_1 + matcher_payout_2;

		let matcher_payout_fee_1 = fee_percentage.mul_floor(matcher_payout_1);
		let matcher_payout_fee_2 = fee_percentage.mul_floor(matcher_payout_2);
		let _matcher_payout_fee = matcher_payout_fee_1 + matcher_payout_fee_2;
		let matcher_pauout_after_fee_1 = matcher_payout_1 - matcher_payout_fee_1;
		let matcher_pauout_after_fee_2 = matcher_payout_2 - matcher_payout_fee_2;
		let _matcher_pauout_after_fee = matcher_pauout_after_fee_1 + matcher_pauout_after_fee_2;

		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance
				- (assignment1.fee_per_execution + assignment2.fee_per_execution + matcher_payout)
		);

		// Job got removed after the deregister call
		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));

		// the full budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));

		assert_eq!(
			events(),
			[
				RuntimeEvent::Balances(pallet_balances::Event::BalanceSet {
					who: alice_account_id(),
					free: consumer_initial_balance
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_2_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: total_reward
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobExecutionMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: matcher_payout_fee_1,
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: bob_account_id(),
					amount: matcher_pauout_after_fee_1,
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: matcher_payout_fee_2,
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: bob_account_id(),
					amount: matcher_pauout_after_fee_2,
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_2_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: assignment1.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt {
					amount: assignment1.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: assignment2.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt {
					amount: assignment2.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: total_reward
						- (assignment1.fee_per_execution
							+ assignment2.fee_per_execution
							+ matcher_payout)
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_deregister_on_assigned_job_for_competing_2() {
	let now: u64 = 1_671_800_400_000 - <Test as Config>::MatchingCompetingDueDelta::get();

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Competing,
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		let _ = Balances::force_set_balance(RuntimeOrigin::root(), alice_account_id(), 100_000_000);

		let consumer_initial_balance = 100_000_000u128;
		let processor_initial_balance = 10_000_000u128;
		let pallet_initial_balance = 10_000_000u128;

		assert_eq!(Balances::free_balance(alice_account_id()), consumer_initial_balance);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(processor_account_id()), processor_initial_balance);
		assert_eq!(Balances::free_balance(pallet_acurast_acount()), pallet_initial_balance);
		assert_eq!(Balances::free_balance(pallet_fees_account()), pallet_initial_balance);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));

		assert_eq!(12_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			vec![ExecutionMatch {
				job_id: job_id1.clone(),
				execution_index: 0,
				sources: vec![PlannedExecution { source: processor_account_id(), start_delay: 0 },]
					.try_into()
					.unwrap(),
			}]
			.try_into()
			.unwrap(),
		));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			0,
			PubKeys::default(),
		));

		later(registration1.schedule.start_time);

		let mut assignment1 =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()).unwrap();

		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			ExecutionResult::Success(b"JOB_EXECUTED".to_vec().try_into().unwrap()),
		));

		assignment1.sla.met = 1;

		later(now + registration1.schedule.interval);

		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			vec![ExecutionMatch {
				job_id: job_id1.clone(),
				execution_index: 1,
				sources: vec![PlannedExecution {
					source: processor_2_account_id(),
					start_delay: 0,
				},]
				.try_into()
				.unwrap(),
			}]
			.try_into()
			.unwrap(),
		));

		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_2_account_id()),
			job_id1.clone(),
			1,
			PubKeys::default(),
		));

		let assignment2 =
			AcurastMarketplace::stored_matches(processor_2_account_id(), job_id1.clone()).unwrap();

		let total_reward = registration1.extra.requirements.reward
			* (registration1.extra.requirements.slots as u128)
			* (registration1.schedule.execution_count() as u128);
		let fee_percentage = FeeManagerImpl::get_fee_percentage();
		let matcher_percentage = FeeManagerImpl::get_matcher_percentage();
		let matcher_payout = matcher_percentage
			.mul_floor(registration1.extra.requirements.reward - assignment1.fee_per_execution)
			+ matcher_percentage
				.mul_floor(registration1.extra.requirements.reward - assignment2.fee_per_execution);
		let matcher_payout_fee = fee_percentage.mul_floor(matcher_payout);
		let matcher_payout_afer_fee = matcher_payout - matcher_payout_fee;

		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance - total_reward
		);
		assert_eq!(Balances::free_balance(processor_2_account_id()), processor_initial_balance);
		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));
		assert_eq!(
			Balances::free_balance(alice_account_id()),
			consumer_initial_balance
				- (assignment1.fee_per_execution + assignment2.fee_per_execution + matcher_payout)
		);

		// Job got removed after the deregister call
		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));

		// the full budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));

		assert_eq!(
			events(),
			[
				RuntimeEvent::Balances(pallet_balances::Event::BalanceSet {
					who: alice_account_id(),
					free: consumer_initial_balance
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_2_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: total_reward
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobExecutionMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: matcher_payout_fee / 2
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: bob_account_id(),
					amount: matcher_payout_afer_fee / 2
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: assignment1.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt {
					amount: assignment1.fee_per_execution
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::ExecutionSuccess(
					job_id1.clone(),
					b"JOB_EXECUTED".to_vec().try_into().unwrap()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::ReportedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobExecutionMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: matcher_payout_fee / 2
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: bob_account_id(),
					amount: matcher_payout_afer_fee / 2
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_2_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: assignment2.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt {
					amount: assignment2.fee_per_execution
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: total_reward
						- (assignment1.fee_per_execution
							+ assignment2.fee_per_execution
							+ matcher_payout)
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_match() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};
	let registration2 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 10_000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		let chain = attestation_chain();
		assert_ok!(Acurast::submit_attestation(
			RuntimeOrigin::signed(processor_account_id()),
			chain.clone()
		));
		assert_ok!(validate_and_extract_attestation::<Test>(&processor_account_id(), &chain));

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		assert_ok!(AcurastCompute::create_pool(
			RuntimeOrigin::root(),
			*b"cpu-ops-per-second______",
			Perquintill::from_percent(25),
			bounded_vec![],
		));
		let pool_id = AcurastCompute::last_metric_pool_id();
		let manager =
			<Test as pallet_acurast_compute::Config>::ManagerProviderForEligibleProcessor::lookup(
				&processor_account_id(),
			)
			.unwrap();
		let _ = AcurastCompute::commit(&processor_account_id(), &manager, &[(pool_id, 1, 2)]);

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);
		let job_id2 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 2);

		assert_ok!(Acurast::register_with_min_metrics(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
			bounded_vec![(pool_id, 1, 4)],
		));
		assert_eq!(12_000_000, AcurastMarketplace::reserved(&job_id1));
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration2.clone(),
		));
		assert_eq!(12_000_000, AcurastMarketplace::reserved(&job_id2));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(
				MultiOrigin::Acurast(alice_account_id()),
				initial_job_id + 1
			)
		);

		let job_match1 = Match {
			job_id: job_id1.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 0,
			}],
		};
		let job_match2 = Match {
			job_id: job_id2.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 5_000,
			}],
		};

		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			vec![job_match1.clone(), job_match2.clone()].try_into().unwrap(),
		));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);
		// matcher got paid out already so job budget decreased
		assert_eq!(12000000, AcurastMarketplace::reserved(&job_id1));
		assert_eq!(12000000, AcurastMarketplace::reserved(&job_id2));

		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			PubKeys::default(),
		));
		assert_eq!(
			Some(JobStatus::Assigned(1)),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		// pretend time moved on
		assert_eq!(1, System::block_number());
		later(registration1.schedule.start_time + 3000); // pretend actual execution until report call took 3 seconds
		assert_eq!(2, System::block_number());

		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			ExecutionResult::Success(operation_hash())
		));
		// job budget decreased by reward worth one execution
		assert_eq!(10796000, AcurastMarketplace::reserved(&job_id1));
		let assignment1 =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()).unwrap();
		let assignment2 =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id2.clone()).unwrap();
		// average reward updated on acknowledged
		assert_eq!(
			Some((assignment1.fee_per_execution + assignment2.fee_per_execution) / 2),
			AcurastMarketplace::average_reward()
		);
		// reputation updated to around ~60%
		assert_eq!(
			Permill::from_parts(611_764),
			BetaReputation::<u128>::normalize(
				AcurastMarketplace::stored_reputation(processor_account_id()).unwrap()
			)
			.unwrap()
		);
		assert_eq!(
			Some(Assignment {
				execution: ExecutionSpecifier::All,
				slot: 0,
				start_delay: 0,
				fee_per_execution: 5000,
				acknowledged: true,
				sla: SLA { total: 2, met: 1 },
				pub_keys: PubKeys::default(),
			}),
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()),
		);
		// Job still assigned after one execution
		assert_eq!(
			Some(JobStatus::Assigned(1)),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1),
		);

		// pretend time moved on
		later(registration1.schedule.range(0).1);
		assert_eq!(3, System::block_number());

		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			ExecutionResult::Success(operation_hash())
		));
		// job budget decreased by reward worth one execution
		assert_eq!(10791000, AcurastMarketplace::reserved(&job_id1));

		later(registration1.schedule.end_time + 1);
		assert_eq!(4, System::block_number());
		assert_eq!(Some(2), AcurastMarketplace::total_assigned());
		// reputation increased
		assert_eq!(
			Permill::from_parts(678_601),
			BetaReputation::<u128>::normalize(
				AcurastMarketplace::stored_reputation(processor_account_id()).unwrap()
			)
			.unwrap()
		);
		// Job still assigned after last execution
		assert_eq!(
			Some(JobStatus::Assigned(1)),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1),
		);

		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1,));

		assert_eq!(
			None,
			AcurastMarketplace::stored_matches(processor_account_id(), job_id1.clone()),
		);

		// Job no longer assigned after finalization
		assert_eq!(None, AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1));
		// Job KeyID got removed
		assert_eq!(None, AcurastMarketplace::job_key_ids(&job_id1));
		// the remaining budget got refunded
		assert_eq!(0, AcurastMarketplace::reserved(&job_id1));
		// but job2 still have full budget
		assert_eq!(12000000, AcurastMarketplace::reserved(&job_id2));

		assert_eq!(
			events(),
			[
				RuntimeEvent::Acurast(pallet_acurast::Event::AttestationStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::AcurastCompute(pallet_acurast_compute::Event::PoolCreated(
					1,
					MetricPool {
						config: bounded_vec![],
						name: *b"cpu-ops-per-second______",
						reward: ProvisionalBuffer::new(Perquintill::from_percent(25)),
						total: SlidingBuffer::new(0),
						total_with_bonus: SlidingBuffer::new(0),
					}
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id2.clone(),
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id1.clone()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id2.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: 359700
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: charlie_account_id(),
					amount: 839300
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: 5000
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt { amount: 5000 }),
				RuntimeEvent::AcurastMarketplace(crate::Event::ExecutionSuccess(
					job_id1.clone(),
					operation_hash()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::ReportedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: 5000
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt { amount: 5000 }),
				RuntimeEvent::AcurastMarketplace(crate::Event::ExecutionSuccess(
					job_id1.clone(),
					operation_hash()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::ReportedV2(
					job_id1.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: alice_account_id(),
					amount: 10791000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationRemoved(
					job_id1.clone()
				))
			]
		);
	});
}

#[test]
fn test_multi_assignments() {
	let now = 1_694_795_700_000; // 15.09.2023 17:35

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 1000,
			start_time: 1_694_796_000_000, // 15.09.2023 17:40
			end_time: 1_694_796_120_000,   // 15.09.2023 17:42 (2 minutes later)
			interval: 10000,               // 10 seconds
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 4,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let _ =
			Balances::force_set_balance(RuntimeOrigin::root(), alice_account_id(), 1_000_000_000);

		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		let processors = [
			(processor_account_id(), attestation_chain()),
			(processor_2_account_id(), attestation_chain_processor_2()),
			(processor_3_account_id(), attestation_chain_processor_3()),
			(processor_4_account_id(), attestation_chain_processor_4()),
		];

		let _attestations: Vec<Attestation> = processors
			.iter()
			.map(|(processor, attestation_chain)| {
				assert_ok!(Acurast::submit_attestation(
					RuntimeOrigin::signed(processor.clone()),
					attestation_chain.clone()
				));
				let attestation =
					validate_and_extract_attestation::<Test>(processor, attestation_chain).unwrap();

				assert_ok!(AcurastMarketplace::advertise(
					RuntimeOrigin::signed(processor.clone()),
					ad.clone(),
				));
				assert_eq!(
					Some(AdvertisementRestriction::new(
						ad.allowed_consumers.clone(),
						JobModules::default()
					)),
					AcurastMarketplace::stored_advertisement(processor)
				);

				attestation
			})
			.collect();

		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(
				MultiOrigin::Acurast(alice_account_id()),
				initial_job_id + 1
			)
		);

		let job_sources: PlannedExecutions<AccountId, <Test as pallet_acurast::Config>::MaxSlots> =
			processors
				.iter()
				.map(|(processor, _)| PlannedExecution {
					source: processor.clone(),
					start_delay: 0,
				})
				.collect::<Vec<PlannedExecution<AccountId>>>()
				.try_into()
				.unwrap();

		let job_match = Match { job_id: job_id1.clone(), sources: job_sources };

		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			vec![job_match.clone()].try_into().unwrap(),
		));

		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);
		// pretend current time
		let start_time = registration.schedule.start_time;
		processors.iter().for_each(|(processor, _)| {
			//later(start_time);
			Timestamp::set_timestamp(start_time);
			assert_ok!(AcurastMarketplace::acknowledge_match(
				RuntimeOrigin::signed(processor.clone()),
				job_id1.clone(),
				PubKeys::default(),
			));
		});

		assert_eq!(
			Some(JobStatus::Assigned(processors.len() as u8)),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		// matcher got rewarded already so job budget decreased
		assert_eq!(259204800, AcurastMarketplace::reserved(&job_id1));
		// average reward only updated at end of job
		assert_eq!(
			Some(
				processors
					.iter()
					.fold(0u128, |acc, (p, _)| {
						let asssignment =
							AcurastMarketplace::stored_matches(p, job_id1.clone()).unwrap();
						acc + asssignment.fee_per_execution
					})
					.div(processors.len() as u128)
			),
			AcurastMarketplace::average_reward()
		);
		// reputation still ~50%
		assert_eq!(
			Permill::from_parts(509_803),
			BetaReputation::<u128>::normalize(
				AcurastMarketplace::stored_reputation(processor_account_id()).unwrap()
			)
			.unwrap()
		);
		processors.iter().enumerate().for_each(|(slot, (processor, _))| {
			assert_eq!(
				Some(Assignment {
					execution: ExecutionSpecifier::All,
					slot: slot as u8,
					start_delay: 0,
					fee_per_execution: 1000,
					acknowledged: true,
					sla: SLA { total: 12, met: 0 },
					pub_keys: PubKeys::default(),
				}),
				AcurastMarketplace::stored_matches(processor, job_id1.clone()),
			);
			assert_ok!(AcurastMarketplace::report(
				RuntimeOrigin::signed(processor.clone()),
				job_id1.clone(),
				ExecutionResult::Success(operation_hash())
			));
			assert_eq!(
				Some(Assignment {
					execution: ExecutionSpecifier::All,
					slot: slot as u8,
					start_delay: 0,
					fee_per_execution: 1000,
					acknowledged: true,
					sla: SLA { total: 12, met: 1 },
					pub_keys: PubKeys::default(),
				}),
				AcurastMarketplace::stored_matches(processor, job_id1.clone()),
			);
		});

		// Processors are still assigned after one execution
		assert_eq!(
			Some(JobStatus::Assigned(processors.len() as u8)),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		let next_timestamp = registration.schedule.start_time + registration.schedule.interval;
		Timestamp::set_timestamp(next_timestamp);

		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id1.clone(),
			ExecutionResult::Success(operation_hash())
		));
		// job budget decreased by reward worth one execution
		assert_eq!(259199800, AcurastMarketplace::reserved(&job_id1));

		// pretend time moved on
		later(registration.schedule.end_time);

		assert_eq!(259199800, AcurastMarketplace::reserved(&job_id1));

		processors.iter().for_each(|(processor, _)| {
			assert_ok!(AcurastMarketplace::report(
				RuntimeOrigin::signed(processor.clone()),
				job_id1.clone(),
				ExecutionResult::Success(operation_hash())
			));
			assert_eq!(None, AcurastMarketplace::stored_matches(processor, job_id1.clone()),)
		});

		assert_eq!(Some(1), AcurastMarketplace::total_assigned());
	});
}

#[test]
fn test_no_match_schedule_overlap() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min -> 2 executions fit
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	let registration2 = JobRegistrationFor::<Test> {
		script: script_random_value(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_802_200_000, // 23.12.2022 13:30
			end_time: 1_671_805_800_000,   // 23.12.2022 14:30 (one hour later)
			interval: 1_200_000,           // 20min -> 3 executions fit
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		let job_id1 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);
		let job_id2 = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 2);

		// pretend current time
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));

		// register first job
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(&job_id1.0, &job_id1.1)
		);

		// register second job
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration2.clone(),
		));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(&job_id1.0, job_id1.1 + 1)
		);

		// the first job matches because capacity left
		let m = Match {
			job_id: job_id1.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 0,
			}],
		};
		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			vec![m.clone()].try_into().unwrap(),
		));

		// this one does not match anymore
		let m2 = Match {
			job_id: job_id2.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 0,
			}],
		};
		assert_err_ignore_postinfo!(
			AcurastMarketplace::propose_matching(
				RuntimeOrigin::signed(charlie_account_id()),
				vec![m2.clone()].try_into().unwrap(),
			),
			Error::<Test>::ScheduleOverlapInMatch
		);

		assert_eq!(
			events(),
			[
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id1.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 18_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2((
					job_id2.0.clone(),
					job_id2.1
				))),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id1.clone()
				)),
			]
		);
	});
}

#[test]
fn test_no_match_insufficient_reputation() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min -> 2 executions fit
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: Some(1_000_000),
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		// pretend current time
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));

		// register job
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
		));
		assert_eq!(
			Some(JobStatus::Open),
			AcurastMarketplace::stored_job_status(&job_id.0, job_id.1)
		);

		// the job matches except insufficient reputation
		let m = Match {
			job_id: job_id.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 0,
			}],
		};
		assert_err_ignore_postinfo!(
			AcurastMarketplace::propose_matching(
				RuntimeOrigin::signed(charlie_account_id()),
				vec![m.clone()].try_into().unwrap(),
			),
			Error::<Test>::InsufficientReputationInMatch
		);

		assert_eq!(
			events(),
			[
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id.clone()
				)),
				// no match event for job
			]
		);
	});
}

#[test]
fn test_report_afer_last_report() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		// pretend current time
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_eq!(
			Some(AdvertisementRestriction::new(
				ad.allowed_consumers.clone(),
				JobModules::default()
			)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));

		let m = Match {
			job_id: job_id.clone(),
			sources: bounded_vec![PlannedExecution {
				source: processor_account_id(),
				start_delay: 0,
			}],
		};
		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			vec![m.clone()].try_into().unwrap(),
		));

		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			PubKeys::default(),
		));

		// report twice with success
		// -------------------------

		// pretend time moved on
		let mut iter = registration.schedule.iter(0).unwrap();
		later(iter.next().unwrap() + 1000);
		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			ExecutionResult::Success(operation_hash())
		));

		// pretend time moved on
		later(iter.next().unwrap() + 1000);
		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			ExecutionResult::Success(operation_hash())
		));

		// third report is illegal!
		later(registration.schedule.range(0).1 + 1000);
		assert_err!(
			AcurastMarketplace::report(
				RuntimeOrigin::signed(processor_account_id()),
				job_id.clone(),
				ExecutionResult::Success(operation_hash())
			),
			Error::<Test>::ReportFromUnassignedSource
		);

		assert_eq!(
			events(),
			[
				RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
					processor_account_id()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: alice_account_id(),
					to: pallet_acurast_acount(),
					amount: 12_000_000
				}),
				RuntimeEvent::Acurast(pallet_acurast::Event::JobRegistrationStoredV2(
					job_id.clone()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationMatchedV2(
					job_id.clone()
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: pallet_fees_account(),
					amount: 359700
				}),
				RuntimeEvent::Balances(pallet_balances::Event::Transfer {
					from: pallet_acurast_acount(),
					to: charlie_account_id(),
					amount: 839300
				}),
				RuntimeEvent::AcurastMarketplace(crate::Event::JobRegistrationAssignedV2(
					job_id.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: 5000
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt { amount: 5000 }),
				RuntimeEvent::AcurastMarketplace(crate::Event::ExecutionSuccess(
					job_id.clone(),
					operation_hash()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::ReportedV2(
					job_id.clone(),
					processor_account_id(),
				)),
				RuntimeEvent::Balances(pallet_balances::Event::Withdraw {
					who: pallet_acurast_acount(),
					amount: 5000
				}),
				RuntimeEvent::Balances(pallet_balances::Event::BurnedDebt { amount: 5000 }),
				RuntimeEvent::AcurastMarketplace(crate::Event::ExecutionSuccess(
					job_id.clone(),
					operation_hash()
				)),
				RuntimeEvent::AcurastMarketplace(crate::Event::ReportedV2(
					job_id.clone(),
					processor_account_id(),
				)),
			]
		);
	});
}

#[test]
fn test_report_window() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));
		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			vec![Match {
				job_id: job_id.clone(),
				sources: bounded_vec![PlannedExecution {
					source: processor_account_id(),
					start_delay: 0,
				}],
			}]
			.try_into()
			.unwrap(),
		));
		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			PubKeys::default(),
		));

		let report = || {
			AcurastMarketplace::report(
				RuntimeOrigin::signed(processor_account_id()),
				job_id.clone(),
				ExecutionResult::Success(operation_hash()),
			)
		};
		let start = registration.schedule.start_time;
		let tolerance = <Test as Config>::ReportTolerance::get();

		assert_err!(report(), Error::<Test>::ReportOutsideSchedule);

		later(start + registration.schedule.duration + tolerance + 1000);
		assert_err!(report(), Error::<Test>::ReportOutsideSchedule);

		later(start + registration.schedule.interval + 1000);
		assert_ok!(report());
		assert_eq!(None, crate::NextReportIndex::<Test>::get(&job_id, processor_account_id()));
	});
}

#[test]
fn test_acknowledge_with_small_matcher_reward() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 7_000,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));
		assert_ok!(AcurastMarketplace::propose_matching(
			RuntimeOrigin::signed(eve_account_id()),
			vec![Match {
				job_id: job_id.clone(),
				sources: bounded_vec![PlannedExecution {
					source: processor_account_id(),
					start_delay: 0,
				}],
			}]
			.try_into()
			.unwrap(),
		));
		let reserved = AcurastMarketplace::reserved(&job_id);

		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			PubKeys::default(),
		));
		assert_eq!(reserved, AcurastMarketplace::reserved(&job_id));
		assert_eq!(0, Balances::free_balance(eve_account_id()));
	});
}

#[test]
fn test_deploy_reuse_keys_same_editor() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};
	let registration2 = JobRegistrationFor::<Test> {
		script: script_random_value(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 10_000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	let key_id =
		H256::from_slice(&hex!("e2259508cea453c056f02d233c2c94b5aae27b401baabd1bbccaacfb230075a5"));

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));

		let job_id1: (MultiOrigin<sp_core::crypto::AccountId32>, u128) =
			(MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		let deployhemt_hash1 = <Test as Config>::DeploymentHashing::hash(
			&(job_id1.0.clone(), registration1.script.clone()).encode(),
		);

		assert_ok!(AcurastMarketplace::deploy(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
			pallet_acurast::ScriptMutability::Mutable(None),
			None,
			None
		));

		assert_eq!(Some(key_id), AcurastMarketplace::job_key_ids(job_id1.clone()));
		// assert_eq!(vec![key_id], <crate::pallet::DeploymentKeyIds::<Test>>::iter_keys().collect::<Vec<H256>>());
		assert_eq!(Some(key_id), AcurastMarketplace::deployment_key_ids(deployhemt_hash1));

		// deregister job1 to demonstrate that even then we can extend job1 with job2
		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));

		// register different script as extension
		let job_id2: (MultiOrigin<sp_core::crypto::AccountId32>, u128) =
			(MultiOrigin::Acurast(alice_account_id()), initial_job_id + 2);

		let deployhemt_hash2 = <Test as Config>::DeploymentHashing::hash(
			&(job_id2.0.clone(), registration2.script.clone()).encode(),
		);

		assert_ok!(AcurastMarketplace::deploy(
			RuntimeOrigin::signed(alice_account_id()),
			registration2,
			pallet_acurast::ScriptMutability::Mutable(None),
			Some(job_id1.clone()),
			None
		));

		// job key is same for job1 and job2
		assert_eq!(Some(key_id), AcurastMarketplace::job_key_ids(job_id2.clone()));
		// assert_eq!(vec![key_id], <crate::pallet::DeploymentKeyIds::<Test>>::iter_keys().collect::<Vec<H256>>());
		// job1's deployment key no longer points to any KeyId
		assert_eq!(None, AcurastMarketplace::deployment_key_ids(deployhemt_hash1));
		// the new deployment_hash of job2 now points to the key_id previously "owned" by the predecessor deployment
		assert_eq!(Some(key_id), AcurastMarketplace::deployment_key_ids(deployhemt_hash2));
	});
}

#[test]
fn test_deploy_reuse_keys_different_editor() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};
	let registration2 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 10_000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	let key_id =
		H256::from_slice(&hex!("e2259508cea453c056f02d233c2c94b5aae27b401baabd1bbccaacfb230075a5"));

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));

		let job_id1: (MultiOrigin<sp_core::crypto::AccountId32>, u128) =
			(MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		let deployhemt_hash = <Test as Config>::DeploymentHashing::hash(
			&(job_id1.0.clone(), registration1.script.clone()).encode(),
		);

		assert_ok!(AcurastMarketplace::deploy(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
			pallet_acurast::ScriptMutability::Mutable(Some(bob_account_id())),
			None,
			None
		));

		assert_eq!(Some(key_id), AcurastMarketplace::job_key_ids(job_id1.clone()));
		// assert_eq!(vec![key_id], <crate::pallet::DeploymentKeyIds::<Test>>::iter_keys().collect::<Vec<H256>>());
		assert_eq!(Some(key_id), AcurastMarketplace::deployment_key_ids(deployhemt_hash));

		// deregister job1 to demonstrate that even then we can extend job1 with job2
		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));

		// register same script as extension (is possible even job1's editor is not equals owner)
		let job_id2: (MultiOrigin<sp_core::crypto::AccountId32>, u128) =
			(MultiOrigin::Acurast(alice_account_id()), initial_job_id + 2);
		assert_ok!(AcurastMarketplace::deploy(
			RuntimeOrigin::signed(alice_account_id()),
			registration2,
			pallet_acurast::ScriptMutability::Mutable(Some(bob_account_id())),
			Some(job_id1.clone()),
			None
		));

		// job key is same for job1 and job2
		assert_eq!(Some(key_id), AcurastMarketplace::job_key_ids(job_id2.clone()));
		// assert_eq!(vec![key_id], <crate::pallet::DeploymentKeyIds::<Test>>::iter_keys().collect::<Vec<H256>>());
		// job1's equal job2's deployment key still point to same key_id
		assert_eq!(Some(key_id), AcurastMarketplace::deployment_key_ids(deployhemt_hash));
	});
}

#[test]
fn test_deploy_reuse_keys_different_editor_script_edit_fails() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	// 1000 is the smallest amount accepted by T::AssetTransactor::lock_asset for the asset used
	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration1 = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};
	let registration2 = JobRegistrationFor::<Test> {
		script: script_random_value(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 10_000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	let key_id =
		H256::from_slice(&hex!("e2259508cea453c056f02d233c2c94b5aae27b401baabd1bbccaacfb230075a5"));

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();

		// pretend current time
		later(now);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));

		let job_id1: (MultiOrigin<sp_core::crypto::AccountId32>, u128) =
			(MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);

		let deployhemt_hash1 = <Test as Config>::DeploymentHashing::hash(
			&(job_id1.0.clone(), registration1.script.clone()).encode(),
		);

		assert_ok!(AcurastMarketplace::deploy(
			RuntimeOrigin::signed(alice_account_id()),
			registration1.clone(),
			pallet_acurast::ScriptMutability::Mutable(Some(bob_account_id())),
			None,
			None
		));

		assert_eq!(Some(key_id), AcurastMarketplace::job_key_ids(job_id1.clone()));
		// assert_eq!(vec![key_id], <crate::pallet::DeploymentKeyIds::<Test>>::iter_keys().collect::<Vec<H256>>());
		assert_eq!(Some(key_id), AcurastMarketplace::deployment_key_ids(deployhemt_hash1));

		// deregister job1 to demonstrate that even then we can extend job1 with job2
		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id1.1));

		// register different script fails because editor of job1 is not equals owner
		assert_err!(
			AcurastMarketplace::deploy(
				RuntimeOrigin::signed(alice_account_id()),
				registration2,
				pallet_acurast::ScriptMutability::Mutable(None),
				Some(job_id1),
				None
			),
			Error::<Test>::OnlyEditorCanEditScript
		);
	});
}

/// Registration is rejected when `duration` is below `Config::MinDuration` and accepted at the bound.
#[test]
fn test_register_rejects_duration_below_minimum() {
	let now: u64 = 1_671_800_100_000;
	let make = |duration: u64| JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration,
			start_time: 1_671_800_400_000,
			end_time: 1_671_804_000_000,
			interval: 1_800_000,
			max_start_delay: 5000,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));

		// below the configured minimum (mock `MinDuration` == 1000) -> rejected
		assert_err!(
			Acurast::register(RuntimeOrigin::signed(alice_account_id()), make(999)),
			Error::<Test>::JobRegistrationDurationBelowMinimum
		);

		// exactly at the minimum -> accepted
		assert_ok!(Acurast::register(RuntimeOrigin::signed(alice_account_id()), make(1000)));
	});
}

/// Builds a minimal single-execution registration with a configurable `start_time` /
/// `max_start_delay`, used by the start-window tests below.
fn registration_starting_at(start_time: u64, max_start_delay: u64) -> JobRegistrationFor<Test> {
	JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 1000,
			start_time,
			end_time: start_time + 1_800_000,
			interval: 1_800_000,
			max_start_delay,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	}
}

/// Registration is rejected when `start_time` lies further than `Config::MaxStartWindow` in the
/// future, and accepted exactly at the bound.
#[test]
fn test_register_rejects_start_too_far_in_future() {
	let now: u64 = 1_671_800_100_000;
	let window = <Test as Config>::MaxStartWindow::get();

	ExtBuilder.build().execute_with(|| {
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));

		// one millisecond beyond the window -> rejected
		assert_err!(
			Acurast::register(
				RuntimeOrigin::signed(alice_account_id()),
				registration_starting_at(now + window + 1, 5000)
			),
			Error::<Test>::JobRegistrationStartTooFarInFuture
		);

		// exactly at the window -> accepted
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration_starting_at(now + window, 5000)
		));
	});
}

/// Registration is rejected when `max_start_delay` exceeds `Config::MaxStartDelay`, and accepted
/// exactly at the bound. Without this, `max_start_delay` would be an unbounded way to push the
/// actual first execution past the start window.
#[test]
fn test_register_rejects_max_start_delay_above_maximum() {
	let now: u64 = 1_671_800_100_000;
	let max_start_delay = <Test as Config>::MaxStartDelay::get();

	ExtBuilder.build().execute_with(|| {
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));

		assert_err!(
			Acurast::register(
				RuntimeOrigin::signed(alice_account_id()),
				registration_starting_at(now + 300_000, max_start_delay + 1)
			),
			Error::<Test>::JobRegistrationMaxStartDelayExceeded
		);

		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration_starting_at(now + 300_000, max_start_delay)
		));
	});
}

fn next_block() {
	if System::block_number() >= 1 {
		// pallet_acurast_marketplace::on_finalize(System::block_number());
		Timestamp::on_finalize(System::block_number());
	}
	System::set_block_number(System::block_number() + 1);
	Timestamp::on_initialize(System::block_number());
}

/// A helper function to move time on in tests. It ensures `Timestamp::set` is only called once per block by advancing the block otherwise.
fn later(now: u64) {
	// If this is not the very first timestamp ever set, we always advance the block before setting new time
	// this is because setting it twice in a block is not legal
	if Timestamp::get() > 0 {
		// pretend block was finalized
		let b = System::block_number();
		next_block(); // we cannot set time twice in same block
		assert_eq!(b + 1, System::block_number());
	}
	// pretend time moved on
	assert_ok!(Timestamp::set(RuntimeOrigin::none(), now));
}

#[test]
fn test_deregister_during_execution() {
	let start: u64 = 1_671_800_400_000;
	let interval: u64 = 300_000;
	let ad = advertisement(1000, 1, 100_000, 50_000, 100);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 150_000,
			start_time: start,
			end_time: start + 3 * interval,
			interval,
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Competing,
				slots: 1,
				reward: 3_000_000,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		later(start - <Test as Config>::MatchingCompetingDueDelta::get());

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));

		let match_execution = |execution_index: u64| {
			AcurastMarketplace::propose_execution_matching(
				RuntimeOrigin::signed(bob_account_id()),
				vec![ExecutionMatch {
					job_id: job_id.clone(),
					execution_index,
					sources: vec![PlannedExecution {
						source: processor_account_id(),
						start_delay: 0,
					}]
					.try_into()
					.unwrap(),
				}]
				.try_into()
				.unwrap(),
			)
		};

		assert_ok!(match_execution(0));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			0,
			PubKeys::default(),
		));

		later(start + interval - <Test as Config>::MatchingCompetingDueDelta::get() + 10_000);
		assert_ok!(match_execution(1));
		assert_eq!(
			Some(JobStatus::Matched),
			AcurastMarketplace::stored_job_status(&job_id.0, job_id.1)
		);

		let fee = AcurastMarketplace::stored_matches(processor_account_id(), job_id.clone())
			.unwrap()
			.fee_per_execution;
		let issuance = Balances::total_issuance();
		assert_ok!(Acurast::deregister(RuntimeOrigin::signed(alice_account_id()), job_id.1));
		assert_eq!(issuance - fee, Balances::total_issuance());
	});
}

#[test]
fn test_no_repeated_reports_from_stale_execution_index() {
	let start: u64 = 1_671_800_400_000;
	let interval: u64 = 1_800_000;
	let ad = advertisement(1000, 1, 100_000, 50_000, 100);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: start,
			end_time: start + 5 * interval,
			interval,
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Competing,
				slots: 1,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		later(start - <Test as Config>::MatchingCompetingDueDelta::get());
		let _ = Balances::force_set_balance(RuntimeOrigin::root(), alice_account_id(), 100_000_000);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));

		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));

		// --- match + acknowledge execution 0, but never report it
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			vec![ExecutionMatch {
				job_id: job_id.clone(),
				execution_index: 0,
				sources: vec![PlannedExecution { source: processor_account_id(), start_delay: 0 }]
					.try_into()
					.unwrap(),
			}]
			.try_into()
			.unwrap(),
		));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			0,
			PubKeys::default(),
		));
		assert_eq!(Some(0), crate::NextReportIndex::<Test>::get(&job_id, processor_account_id()));

		// --- execution 0 window expires unreported
		later(start + 5000 + <Test as Config>::ReportTolerance::get() + 1);

		// --- match + acknowledge execution 1, again never reported
		later(start + interval - <Test as Config>::MatchingCompetingDueDelta::get());
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			vec![ExecutionMatch {
				job_id: job_id.clone(),
				execution_index: 1,
				sources: vec![PlannedExecution { source: processor_account_id(), start_delay: 0 }]
					.try_into()
					.unwrap(),
			}]
			.try_into()
			.unwrap(),
		));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			1,
			PubKeys::default(),
		));

		let assignment =
			AcurastMarketplace::stored_matches(processor_account_id(), job_id.clone()).unwrap();
		assert_eq!(ExecutionSpecifier::Index(1), assignment.execution);
		assert_eq!(2, assignment.sla.total);
		assert_eq!(0, assignment.sla.met);
		// acknowledge moved the pointer forward to the newest matched execution
		assert_eq!(Some(1), crate::NextReportIndex::<Test>::get(&job_id, processor_account_id()));

		// --- now jump into execution window 2, which was never matched to this processor
		later(start + 2 * interval + 1000);
		let reserved_before = AcurastMarketplace::reserved(&job_id);

		// first report: accepted against execution 2, pointer snapped back to stale index 1
		assert_ok!(AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			ExecutionResult::Success(b"JOB_EXECUTED".to_vec().try_into().unwrap()),
		));
		// the reported execution (2) lies past the assigned one (1), so nothing is left to report:
		// the pointer terminates and the assignment is consumed
		assert_eq!(None, crate::NextReportIndex::<Test>::get(&job_id, processor_account_id()));
		assert_eq!(
			None,
			AcurastMarketplace::stored_matches(processor_account_id(), job_id.clone())
		);

		// exactly one execution fee consumed from consumer escrow
		assert_eq!(
			reserved_before - assignment.fee_per_execution,
			AcurastMarketplace::reserved(&job_id)
		);

		// replay in the same execution window is rejected
		assert_err_ignore_postinfo!(
			AcurastMarketplace::report(
				RuntimeOrigin::signed(processor_account_id()),
				job_id.clone(),
				ExecutionResult::Success(b"JOB_EXECUTED".to_vec().try_into().unwrap()),
			),
			Error::<Test>::ReportFromUnassignedSource
		);
	});
}

#[test]
fn test_unpair_clears_all_assignment_indices() {
	let now: u64 = 1_671_800_100_000; // 23.12.2022 12:55;

	let ad = advertisement(1000, 1, 100_000, 50_000, 8);
	let registration = JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 5000,
			start_time: 1_671_800_400_000, // 23.12.2022 13:00
			end_time: 1_671_804_000_000,   // 23.12.2022 14:00 (one hour later)
			interval: 1_800_000,           // 30min
			max_start_delay: 0,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(Some(bounded_vec![
					PlannedExecution { source: processor_account_id(), start_delay: 0 },
					PlannedExecution { source: processor_2_account_id(), start_delay: 0 }
				])),
				slots: 2,
				reward: 3_000_000 * 2,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};

	ExtBuilder.build().execute_with(|| {
		let initial_job_id = Acurast::job_id_sequence();
		later(now);

		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad.clone(),
		));
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_2_account_id()),
			ad.clone(),
		));

		let job_id = (MultiOrigin::Acurast(alice_account_id()), initial_job_id + 1);
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			registration.clone(),
		));

		// both processors acknowledge, so both hold an assignment and a report index
		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			PubKeys::default(),
		));
		assert_ok!(AcurastMarketplace::acknowledge_match(
			RuntimeOrigin::signed(processor_2_account_id()),
			job_id.clone(),
			PubKeys::default(),
		));
		assert_eq!(
			Some(JobStatus::Assigned(2)),
			AcurastMarketplace::stored_job_status(&job_id.0, &job_id.1)
		);
		assert!(AcurastMarketplace::stored_matches(processor_account_id(), &job_id).is_some());
		assert!(AcurastMarketplace::assigned_processors(&job_id, processor_account_id()).is_some());
		assert!(AcurastMarketplace::next_report_index(&job_id, processor_account_id()).is_some());

		<AcurastMarketplace as OnProcessorUnpaired<AccountId>>::processor_unpaired(
			&processor_account_id(),
			&alice_account_id(),
		);

		// the forward map, the reverse index and the report index are all gone
		assert_eq!(None, AcurastMarketplace::stored_matches(processor_account_id(), &job_id));
		assert_eq!(None, AcurastMarketplace::assigned_processors(&job_id, processor_account_id()));
		assert_eq!(None, AcurastMarketplace::next_report_index(&job_id, processor_account_id()));

		// so are the advertisement and reputation
		assert_eq!(None, AcurastMarketplace::stored_advertisement(processor_account_id()));
		assert_eq!(None, AcurastMarketplace::stored_reputation(processor_account_id()));

		// the processor that is still paired keeps its assignment untouched
		assert!(AcurastMarketplace::stored_matches(processor_2_account_id(), &job_id).is_some());
		assert!(
			AcurastMarketplace::assigned_processors(&job_id, processor_2_account_id()).is_some()
		);
		assert!(AcurastMarketplace::next_report_index(&job_id, processor_2_account_id()).is_some());

		// the job keeps its slot count: releasing a single slot would require the job to become
		// matchable again, which would let a new match overwrite the remaining processor
		assert_eq!(
			Some(JobStatus::Assigned(2)),
			AcurastMarketplace::stored_job_status(&job_id.0, &job_id.1)
		);
	});
}

#[test]
fn test_advertise_requires_manager() {
	ExtBuilder.build().execute_with(|| {
		HasManager::set(&false);

		assert_err!(
			AcurastMarketplace::advertise(
				RuntimeOrigin::signed(processor_account_id()),
				advertisement(1000, 1, 100_000, 50_000, 8),
			),
			Error::<Test>::ProcessorHasNoManager
		);
		assert_err!(
			AcurastMarketplace::update_available_modules(
				RuntimeOrigin::signed(processor_account_id()),
				bounded_vec![JobModule::LLM],
			),
			Error::<Test>::ProcessorHasNoManager
		);
		assert_eq!(None, AcurastMarketplace::stored_advertisement(processor_account_id()));
	});
}

#[test]
fn test_update_available_modules() {
	ExtBuilder.build().execute_with(|| {
		let consumers: BoundedVec<_, _> = bounded_vec![MultiOrigin::Acurast(alice_account_id())];
		let mut ad = advertisement(1000, 1, 100_000, 50_000, 8);
		ad.allowed_consumers = Some(consumers.clone());
		assert_ok!(AcurastMarketplace::advertise(
			RuntimeOrigin::signed(processor_account_id()),
			ad,
		));

		let modules: JobModules = bounded_vec![JobModule::DataEncryption, JobModule::LLM];
		assert_ok!(AcurastMarketplace::update_available_modules(
			RuntimeOrigin::signed(processor_account_id()),
			modules.clone(),
		));

		assert_eq!(
			Some(AdvertisementRestriction::new(Some(consumers), modules)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);
		assert_eq!(
			events().last(),
			Some(&RuntimeEvent::AcurastMarketplace(crate::Event::AdvertisementStoredV2(
				processor_account_id()
			)))
		);
	});
}

#[test]
fn test_update_available_modules_without_prior_advertisement() {
	ExtBuilder.build().execute_with(|| {
		let modules: JobModules = bounded_vec![JobModule::Shell];
		assert_ok!(AcurastMarketplace::update_available_modules(
			RuntimeOrigin::signed(processor_account_id()),
			modules.clone(),
		));

		assert_eq!(
			Some(AdvertisementRestriction::new(None, modules)),
			AcurastMarketplace::stored_advertisement(processor_account_id())
		);
		assert!(AcurastMarketplace::stored_reputation(processor_account_id()).is_some());
	});
}

#[test]
fn test_update_allowed_consumers_merge() {
	ExtBuilder.build().execute_with(|| {
		let processor = processor_account_id();
		let modules: JobModules = bounded_vec![JobModule::LLM];
		let consumers: BoundedVec<_, _> = bounded_vec![MultiOrigin::Acurast(alice_account_id())];
		assert_ok!(AcurastMarketplace::update_available_modules(
			RuntimeOrigin::signed(processor.clone()),
			modules.clone(),
		));

		assert_ok!(
			<AcurastMarketplace as AdvertisementHandler<_, _, _>>::update_allowed_consumers(
				&processor,
				consumers.clone(),
			)
		);
		assert_eq!(
			Some(AdvertisementRestriction::new(Some(consumers), modules.clone())),
			AcurastMarketplace::stored_advertisement(&processor)
		);

		// an empty list allows all consumers
		assert_ok!(
			<AcurastMarketplace as AdvertisementHandler<_, _, _>>::update_allowed_consumers(
				&processor,
				BoundedVec::new(),
			)
		);
		assert_eq!(
			Some(AdvertisementRestriction::new(None, modules)),
			AcurastMarketplace::stored_advertisement(&processor)
		);
	});
}

#[test]
fn test_update_available_modules_is_fundable() {
	let call = RuntimeCall::AcurastMarketplace(crate::Call::update_available_modules {
		available_modules: bounded_vec![JobModule::LLM],
	});
	assert!(<AcurastMarketplace as IsFundableCall<RuntimeCall>>::is_fundable_call(&call));
	assert!(<AcurastMarketplace as IsFundableCall<RuntimeCall>>::is_manager_fundable_call(&call));
}

#[test]
fn test_upgrade_on_current_version_schedules_no_cleanup() {
	use frame_support::traits::GetStorageVersion;

	ExtBuilder.build().execute_with(|| {
		crate::STORAGE_VERSION.put::<AcurastMarketplace>();
		AcurastMarketplace::on_runtime_upgrade();
		assert_eq!(crate::STORAGE_VERSION, AcurastMarketplace::on_chain_storage_version());
		assert_eq!(None, AcurastMarketplace::migration_cursor());
	});
}

#[test]
fn test_zero_budgets_removed_in_idle_time() {
	use crate::{
		migration::{entry_weight, step_weight},
		JobBudgets,
	};
	use frame_support::{
		traits::{Get, GetStorageVersion, StorageVersion},
		weights::{RuntimeDbWeight, Weight},
	};

	const PER_BLOCK: u32 = 50;
	let entries = 2 * PER_BLOCK + 1;
	let cursor_read =
		<<Test as frame_system::Config>::DbWeight as Get<RuntimeDbWeight>>::get().reads(1);
	let budget = cursor_read + step_weight::<Test>() + entry_weight::<Test>() * PER_BLOCK as u64;
	let job_id = |i: u32| (MultiOrigin::Acurast(alice_account_id()), i as u128);
	let count = || JobBudgets::<Test>::iter_values().count();

	let mut ext = ExtBuilder.build();
	ext.execute_with(|| {
		StorageVersion::new(8).put::<AcurastMarketplace>();
		for i in 0..entries {
			JobBudgets::<Test>::insert(job_id(i), if i % 3 == 0 { 7 } else { 0 });
		}
		// nothing is cleared before the upgrade schedules the cleanup
		AcurastMarketplace::on_idle(1u32.into(), budget * 2);
		assert_eq!(entries as usize, count());

		AcurastMarketplace::on_runtime_upgrade();
		assert_eq!(crate::STORAGE_VERSION, AcurastMarketplace::on_chain_storage_version());
		assert_eq!(Some(Default::default()), AcurastMarketplace::migration_cursor());

		assert_eq!(Weight::zero(), AcurastMarketplace::on_idle(1u32.into(), Weight::zero()));
		assert_eq!(entries as usize, count());
	});
	ext.commit_all().unwrap();

	for block in 1..=3u32 {
		ext.execute_with(|| {
			assert!(AcurastMarketplace::on_idle(block.into(), budget * 2).all_lte(budget));
		});
		ext.commit_all().unwrap();
		ext.execute_with(|| {
			let unchecked = AcurastMarketplace::migration_cursor().map_or(0, |cursor| {
				let mut budgets = JobBudgets::<Test>::iter_values();
				budgets.set_last_raw_key(cursor.into_inner());
				budgets.count()
			});
			assert_eq!(entries.saturating_sub(block * PER_BLOCK) as usize, unchecked);
		});
	}

	ext.execute_with(|| {
		assert_eq!(None, AcurastMarketplace::migration_cursor());
		for i in 0..entries {
			assert_eq!(i % 3 == 0, JobBudgets::<Test>::contains_key(job_id(i)));
		}
		assert_eq!(7, AcurastMarketplace::reserved(&job_id(0)));
		let cleanup_events: Vec<_> = events()
			.into_iter()
			.filter(|e| {
				matches!(
					e,
					RuntimeEvent::AcurastMarketplace(
						crate::Event::MigrationStarted | crate::Event::MigrationCompleted
					)
				)
			})
			.collect();
		assert_eq!(
			vec![
				RuntimeEvent::AcurastMarketplace(crate::Event::MigrationStarted),
				RuntimeEvent::AcurastMarketplace(crate::Event::MigrationCompleted),
			],
			cleanup_events
		);

		// a finished cleanup only checks for the cursor
		assert_eq!(cursor_read, AcurastMarketplace::on_idle(4u32.into(), budget));
	});
}

/// How the second job in [`test_fits_schedule_end_to_end`] gets matched.
#[derive(Clone, Copy, Debug)]
enum MatchPath {
	ProposeMatching,
	RegisterInstantMatch,
	DeployInstantMatch,
	ExecutionMatching,
}

/// Execution spans `(start, end)` of `schedule` with `delay`, restricted to `index` if given.
fn execution_spans(schedule: &Schedule, delay: u64, index: Option<u64>) -> Vec<(u64, u64)> {
	(0..schedule.execution_count())
		.filter(|i| index.is_none_or(|index| index == *i))
		.map(|i| {
			let start = schedule.start_time + i * schedule.interval + delay;
			(start, start + schedule.duration)
		})
		.collect()
}

/// Two legitimately registered jobs matched to the same processor through every extrinsic path:
/// the second match fails with `ScheduleOverlapInMatch` iff any of their executions overlap.
#[test]
fn test_fits_schedule_end_to_end() {
	let now: u64 = 1_671_800_100_000;
	let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
	let mut rand = move |max: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % max
	};
	let (mut overlaps, mut fits, mut skipped) = (0u32, 0u32, 0u32);
	for case in 0..3_000u64 {
		let competing = [case % 4 == 1 || case % 4 == 3, case % 4 >= 2];
		let schedule = |rand: &mut dyn FnMut(u64) -> u64, competing: bool, start_time: u64| {
			let interval = match rand(3) {
				0 => 60_000 * (5 + rand(26)),
				1 => 300_000 + rand(1_500_000),
				_ if competing => 300_000 + rand(1_500_000),
				_ => 2_000 + rand(1_800_000),
			};
			let duration = 1_000 + rand((interval - 1_000).min(600_000));
			let periods = 1 + rand(30);
			Schedule {
				duration,
				start_time,
				end_time: start_time + 1 + rand(interval * periods),
				interval,
				max_start_delay: if rand(2) == 0 { 0 } else { rand(5_000) },
			}
		};
		let a_start = now + 400_000 + rand(7_200_000);
		let a = schedule(&mut rand, competing[0], a_start);
		let b_start = match rand(4) {
			0 => a.start_time + a.duration,
			1 => a.start_time + a.duration - 1,
			2 => {
				let period = rand(3);
				a.start_time + a.interval * period + a.duration + rand(3)
			},
			_ => now + 400_000 + rand(7_200_000),
		};
		let b = schedule(&mut rand, competing[1], b_start);
		let (a_delay, b_delay) = (rand(a.max_start_delay + 1), rand(b.max_start_delay + 1));
		let a_index = competing[0].then(|| rand(a.execution_count().min(3)));
		let b_index = competing[1].then(|| rand(b.execution_count().min(3)));
		let path = match b_index {
			Some(_) => MatchPath::ExecutionMatching,
			None => [
				MatchPath::ProposeMatching,
				MatchPath::RegisterInstantMatch,
				MatchPath::DeployInstantMatch,
			][rand(3) as usize],
		};

		// a competing execution is matched shortly before it starts, a single job before its start
		let match_time = |s: &Schedule, index: Option<u64>| match index {
			Some(i) => s.nth_start_time(0, i).unwrap() - 60_000,
			None => now,
		};
		let (a_time, b_time) = (match_time(&a, a_index), match_time(&b, b_index));
		// the first match must still count (not yet past its start) when the second is proposed
		let a_first_start = a.nth_start_time(a_delay, a_index.unwrap_or(0)).unwrap();
		if b_time >= a_first_start {
			skipped += 1;
			continue;
		}
		let expected = execution_spans(&a, a_delay, a_index).iter().any(|x| {
			execution_spans(&b, b_delay, b_index)
				.iter()
				.any(|y| x.0.max(y.0) < x.1.min(y.1))
		});

		let registration = |schedule: &Schedule, competing: bool, instant: Option<u64>| {
			JobRegistrationFor::<Test> {
				script: script(),
				allowed_sources: None,
				allow_only_verified_sources: false,
				schedule: *schedule,
				memory: 5_000u32,
				network_requests: 5,
				storage: 20_000u32,
				required_modules: JobModules::default(),
				extra: RegistrationExtra {
					requirements: JobRequirements {
						assignment_strategy: if competing {
							AssignmentStrategy::Competing
						} else {
							AssignmentStrategy::Single(instant.map(|start_delay| {
								bounded_vec![PlannedExecution {
									source: processor_account_id(),
									start_delay
								}]
							}))
						},
						slots: 1,
						reward: 700_000,
						min_reputation: None,
						processor_version: None,
						runtime: Runtime::NodeJS,
					},
				},
			}
		};
		let propose = |job_id: (MultiOrigin<AccountId>, u128),
		               index: Option<u64>,
		               start_delay: u64| {
			let sources =
				bounded_vec![PlannedExecution { source: processor_account_id(), start_delay }];
			match index {
				Some(execution_index) => AcurastMarketplace::propose_execution_matching(
					RuntimeOrigin::signed(charlie_account_id()),
					vec![ExecutionMatch { job_id, execution_index, sources }].try_into().unwrap(),
				),
				None => AcurastMarketplace::propose_matching(
					RuntimeOrigin::signed(charlie_account_id()),
					vec![Match { job_id, sources }].try_into().unwrap(),
				),
			}
		};

		ExtBuilder.build().execute_with(|| {
			Timestamp::set_timestamp(now);
			assert_ok!(AcurastMarketplace::advertise(
				RuntimeOrigin::signed(processor_account_id()),
				advertisement(1, 1, 100_000, 50_000, 8),
			));
			let first_id = Acurast::job_id_sequence() + 1;
			let a_id = (MultiOrigin::Acurast(alice_account_id()), first_id);
			let b_id = (MultiOrigin::Acurast(alice_account_id()), first_id + 1);
			assert_ok!(Acurast::register(
				RuntimeOrigin::signed(alice_account_id()),
				registration(&a, competing[0], None)
			));
			let second = match path {
				MatchPath::RegisterInstantMatch => None,
				MatchPath::DeployInstantMatch => None,
				_ => Some(Acurast::register(
					RuntimeOrigin::signed(alice_account_id()),
					registration(&b, competing[1], None),
				)),
			};
			if let Some(result) = second {
				assert_ok!(result);
			}

			Timestamp::set_timestamp(a_time);
			assert_ok!(propose(a_id, a_index, a_delay));

			Timestamp::set_timestamp(b_time);
			let result = match path {
				MatchPath::ProposeMatching | MatchPath::ExecutionMatching =>
					propose(b_id, b_index, b_delay).map(|_| ()).map_err(|e| e.error),
				MatchPath::RegisterInstantMatch => Acurast::register(
					RuntimeOrigin::signed(alice_account_id()),
					registration(&b, false, Some(b_delay)),
				)
				.map(|_| ())
				.map_err(|e| e.error),
				MatchPath::DeployInstantMatch => AcurastMarketplace::deploy(
					RuntimeOrigin::signed(alice_account_id()),
					registration(&b, false, Some(b_delay)),
					pallet_acurast::ScriptMutability::Immutable,
					None,
					None,
				)
				.map(|_| ())
				.map_err(|e| e.error),
			};
			let context = format!("case={case} path={path:?} a={a:?} a_delay={a_delay} a_index={a_index:?} b={b:?} b_delay={b_delay}");
			if expected {
				assert_eq!(result, Err(Error::<Test>::ScheduleOverlapInMatch.into()), "{context}");
			} else {
				assert_eq!(result, Ok(()), "{context}");
			}
		});
		if expected {
			overlaps += 1
		} else {
			fits += 1
		}
	}
	assert!(overlaps > 300 && fits > 300, "overlaps={overlaps} fits={fits} skipped={skipped}");
}

#[test]
fn test_register_rejects_executions_ending_beyond_u64() {
	let now: u64 = 1_671_800_100_000;
	let start = now + 3_600_000;
	let registration = |max_start_delay: u64, end_time: u64| JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 60_000,
			start_time: start,
			end_time,
			interval: end_time - 1 - start,
			max_start_delay,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Single(None),
				slots: 1,
				reward: 100_000,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	};
	ExtBuilder.build().execute_with(|| {
		Timestamp::set_timestamp(now);
		let register = |r| Acurast::register(RuntimeOrigin::signed(alice_account_id()), r);
		// the last execution starts at `end_time - 1` and ends exactly at u64::MAX
		assert_ok!(register(registration(0, u64::MAX - 59_999)));
		assert_ok!(register(registration(1, u64::MAX - 60_000)));
		assert_err_ignore_postinfo!(
			register(registration(0, u64::MAX - 59_998)),
			Error::<Test>::CalculationOverflow
		);
		assert_err_ignore_postinfo!(
			register(registration(1, u64::MAX - 59_999)),
			Error::<Test>::CalculationOverflow
		);
	});
}

#[test]
fn test_cleanups_are_free_only_when_every_entry_is_removed() {
	use crate::{AssignedProcessors, JobMatcher, StoredMatches};
	use frame_support::dispatch::{DispatchResultWithPostInfo, Pays};

	let job = |i: u128| (MultiOrigin::Acurast(alice_account_id()), i);
	let assign = |i: u128| {
		StoredMatches::<Test>::insert(
			processor_account_id(),
			job(i),
			Assignment {
				execution: ExecutionSpecifier::All,
				slot: 0,
				start_delay: 0,
				fee_per_execution: 1000,
				acknowledged: true,
				sla: SLA { total: 1, met: 0 },
				pub_keys: PubKeys::default(),
			},
		);
		AssignedProcessors::<Test>::insert(job(i), processor_account_id(), ());
	};
	let pays = |result: DispatchResultWithPostInfo| result.unwrap().pays_fee;

	ExtBuilder.build().execute_with(|| {
		assert_ok!(Timestamp::set(RuntimeOrigin::none(), 1_671_800_100_000));
		(1..=3).for_each(assign);

		assert_eq!(
			Pays::No,
			pays(AcurastMarketplace::cleanup_assignments(
				RuntimeOrigin::signed(processor_account_id()),
				bounded_vec![job(1), job(2)],
			))
		);
		assert_eq!(
			Pays::Yes,
			pays(AcurastMarketplace::cleanup_assignments_for(
				RuntimeOrigin::signed(bob_account_id()),
				processor_account_id(),
				bounded_vec![job(3), job(4)],
			))
		);
		assert_eq!(0, StoredMatches::<Test>::iter_prefix(processor_account_id()).count());

		assert_eq!(
			Pays::Yes,
			pays(AcurastMarketplace::cleanup_job_assignments(
				RuntimeOrigin::signed(bob_account_id()),
				job(1),
			))
		);
		assign(5);
		assert_eq!(
			Pays::No,
			pays(AcurastMarketplace::cleanup_job_assignments(
				RuntimeOrigin::signed(bob_account_id()),
				job(5),
			))
		);
		assert!(AssignedProcessors::<Test>::iter_prefix(job(5)).next().is_none());

		JobMatcher::<Test>::insert(job(6), bob_account_id());
		assert_eq!(
			Pays::No,
			pays(AcurastMarketplace::cleanup_job_matcher(
				RuntimeOrigin::signed(bob_account_id()),
				job(6),
			))
		);
		assert_eq!(
			Pays::Yes,
			pays(AcurastMarketplace::cleanup_job_matcher(
				RuntimeOrigin::signed(bob_account_id()),
				job(6),
			))
		);
	});
}

fn competing_registration(start: u64, end: u64, max_start_delay: u64) -> JobRegistrationFor<Test> {
	JobRegistrationFor::<Test> {
		script: script(),
		allowed_sources: None,
		allow_only_verified_sources: false,
		schedule: Schedule {
			duration: 200_000,
			start_time: start,
			end_time: end,
			interval: 300_000,
			max_start_delay,
		},
		memory: 5_000u32,
		network_requests: 5,
		storage: 20_000u32,
		required_modules: JobModules::default(),
		extra: RegistrationExtra {
			requirements: JobRequirements {
				assignment_strategy: AssignmentStrategy::Competing,
				slots: 1,
				reward: 1_000_000,
				min_reputation: None,
				processor_version: None,
				runtime: Runtime::NodeJS,
			},
		},
	}
}

fn execution_match(
	job_id: &pallet_acurast::JobId<AccountId>,
	execution_index: u64,
	start_delay: u64,
) -> BoundedVec<crate::ExecutionMatchFor<Test>, <Test as Config>::MaxProposedExecutionMatches> {
	vec![ExecutionMatch {
		job_id: job_id.clone(),
		execution_index,
		sources: bounded_vec![PlannedExecution { source: processor_account_id(), start_delay }],
	}]
	.try_into()
	.unwrap()
}

#[test]
fn test_register_competing_limits_max_start_delay_to_matching_window() {
	let start: u64 = 1_700_000_000_000;
	// interval - MatchingCompetingDueDelta
	let limit: u64 = 300_000 - 120_000;
	ExtBuilder.build().execute_with(|| {
		later(start - 100_000);
		assert_err_ignore_postinfo!(
			Acurast::register(
				RuntimeOrigin::signed(alice_account_id()),
				competing_registration(start, start + 300_001, limit + 1)
			),
			Error::<Test>::JobRegistrationMaxStartDelayExceeded
		);
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			competing_registration(start, start + 300_001, limit)
		));
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			competing_registration(start, start + 1, limit + 1)
		));
	});
}

#[test]
fn test_same_source_matched_for_next_execution_reports_both() {
	let start: u64 = 1_700_000_000_000;
	let report = |job_id: &pallet_acurast::JobId<AccountId>| {
		AcurastMarketplace::report(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			ExecutionResult::Success(operation_hash()),
		)
	};
	ExtBuilder.build().execute_with(|| {
		later(start - 100_000);
		let job_id = (MultiOrigin::Acurast(alice_account_id()), Acurast::job_id_sequence() + 1);
		assert_ok!(Acurast::register(
			RuntimeOrigin::signed(alice_account_id()),
			competing_registration(start, start + 300_001, 180_000)
		));
		AcurastMarketplace::do_advertise(&processor_account_id(), None, None).unwrap();

		later(start - 10_000);
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(charlie_account_id()),
			execution_match(&job_id, 0, 0),
		));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			0,
			PubKeys::default(),
		));

		later(start + 190_000);
		assert_err_ignore_postinfo!(
			AcurastMarketplace::propose_execution_matching(
				RuntimeOrigin::signed(bob_account_id()),
				execution_match(&job_id, 1, 100_000),
			),
			Error::<Test>::SourceAssignedToPendingExecutionInMatch
		);
		assert_ok!(AcurastMarketplace::propose_execution_matching(
			RuntimeOrigin::signed(bob_account_id()),
			execution_match(&job_id, 1, 0),
		));
		assert_ok!(AcurastMarketplace::acknowledge_execution_match(
			RuntimeOrigin::signed(processor_account_id()),
			job_id.clone(),
			1,
			PubKeys::default(),
		));

		later(start + 195_000);
		assert_ok!(report(&job_id));
		later(start + 300_000 + 195_000);
		assert_ok!(report(&job_id));
		assert_eq!(
			AcurastMarketplace::stored_matches(processor_account_id(), job_id.clone()),
			None
		);
	});
}
