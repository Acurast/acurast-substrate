use crate::{
	mock::*, stub::*, BalanceFor, BinaryLocation, Error, Event, ManagementEndpoint,
	OnboardingProvider, OnboardingSettings, ProcessorPairingFor, ProcessorPairingUpdateFor,
	UpdateInfo,
};
use acurast_common::{ListUpdateOperation, ManagerIdProvider, ManagerLookup, Version};
use frame_support::{
	assert_err, assert_ok,
	dispatch::Pays,
	sp_runtime::traits::BadOrigin,
	storage::unhashed,
	traits::{fungible::Inspect, GetStorageVersion, StorageVersion},
};
use hex_literal::hex;

fn paired_manager_processor() -> (AccountId, AccountId) {
	let (signer, manager_account) = generate_pair_account();
	let (_, processor_account) = generate_pair_account();
	let timestamp = 1657363915002u64;
	if Timestamp::get() < timestamp {
		let _ = Timestamp::set(RuntimeOrigin::none(), timestamp);
	}
	let signature = generate_signature(&signer, &manager_account, timestamp as u128, 1);
	let pairing = ProcessorPairingFor::<Test>::new_with_proof(
		manager_account.clone(),
		timestamp as u128,
		signature,
	);

	let attestation_chain = attestation_chain();

	assert_ok!(AcurastProcessorManager::onboard(
		RuntimeOrigin::signed(processor_account.clone()),
		pairing.clone(),
		false,
		attestation_chain
	));

	(manager_account, processor_account)
}

pub fn processor_account_id() -> AccountId {
	hex!("b8bc25a2b4c0386b8892b43e435b71fe11fa50533935f027949caf04bcce4694").into()
}

#[test]
fn test_update_processor_pairings_succeed_1() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_ok!(AcurastProcessorManager::heartbeat_with_version(
			RuntimeOrigin::signed(processor_account.clone()),
			Version { platform: 0, build_number: 1 }
		));

		let updates = vec![ProcessorPairingUpdateFor::<Test> {
			operation: ListUpdateOperation::Remove,
			item: ProcessorPairingFor::<Test>::new(processor_account.clone()),
		}];
		let call = AcurastProcessorManager::update_processor_pairings(
			RuntimeOrigin::signed(manager_account.clone()),
			updates.clone().try_into().unwrap(),
		);
		assert_ok!(call);
		assert_eq!(None, AcurastProcessorManager::manager_id_for_processor(&processor_account));
		assert_eq!(None, AcurastProcessorManager::lookup(&processor_account));
		assert_eq!(None, AcurastProcessorManager::processor_last_seen(&processor_account));
		assert_eq!(None, AcurastProcessorManager::processor_version(&processor_account));
		assert_eq!(
			events().into_iter().last().unwrap(),
			RuntimeEvent::AcurastProcessorManager(Event::ProcessorPairingsUpdated(
				manager_account,
				updates.try_into().unwrap()
			))
		);
	});
}

fn unpair(manager_account: &AccountId, processor_account: &AccountId) {
	let updates = vec![ProcessorPairingUpdateFor::<Test> {
		operation: ListUpdateOperation::Remove,
		item: ProcessorPairingFor::<Test>::new(processor_account.clone()),
	}];
	assert_ok!(AcurastProcessorManager::update_processor_pairings(
		RuntimeOrigin::signed(manager_account.clone()),
		updates.try_into().unwrap(),
	));
}

#[test]
fn test_pairing_references_processor_account_until_unpaired() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_eq!(1, System::sufficients(&processor_account));
		System::inc_account_nonce(&processor_account);

		unpair(&manager_account, &processor_account);
		assert!(!frame_system::Account::<Test>::contains_key(&processor_account));
	});
}

#[test]
fn test_unpair_reaps_account_of_pairing_without_reference() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		frame_system::Account::<Test>::mutate(&processor_account, |account| {
			account.sufficients = 0;
			account.nonce = 1;
		});

		unpair(&manager_account, &processor_account);
		assert!(!frame_system::Account::<Test>::contains_key(&processor_account));
	});
}

#[test]
fn test_unpair_keeps_account_with_provider() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		System::inc_providers(&processor_account);

		unpair(&manager_account, &processor_account);
		let account = frame_system::Account::<Test>::get(&processor_account);
		assert_eq!((1, 0), (account.providers, account.sufficients));
	});
}

#[test]
fn test_update_processor_pairings_with_empty_list_creates_no_manager() {
	ExtBuilder.build().execute_with(|| {
		let stranger = alice_account_id();
		assert_eq!(None, AcurastProcessorManager::last_manager_id());

		assert_ok!(AcurastProcessorManager::update_processor_pairings(
			RuntimeOrigin::signed(stranger.clone()),
			vec![].try_into().unwrap(),
		));

		assert_eq!(None, AcurastProcessorManager::last_manager_id());
		assert!(<Test as crate::Config>::ManagerIdProvider::manager_id_for(&stranger).is_err());
	});
}

#[test]
fn test_update_processor_pairings_failure_1() {
	ExtBuilder.build().execute_with(|| {
		let (signer, processor_account) = generate_pair_account();
		let _ = Timestamp::set(RuntimeOrigin::none(), 1657363915010);
		let timestamp = 1657363915002u128;
		let signature = generate_signature(&signer, &alice_account_id(), timestamp, 1);
		let updates = vec![ProcessorPairingUpdateFor::<Test> {
			operation: ListUpdateOperation::Add,
			item: ProcessorPairingFor::<Test>::new_with_proof(
				processor_account.clone(),
				1657363915003u128,
				signature,
			),
		}];
		let call = AcurastProcessorManager::update_processor_pairings(
			RuntimeOrigin::signed(alice_account_id()),
			updates.clone().try_into().unwrap(),
		);
		assert_err!(call, Error::<Test>::CallDeprecated);
	});
}

#[test]
fn test_recover_funds_is_deprecated() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_ok!(Balances::transfer_allow_death(
			RuntimeOrigin::signed(alice_account_id()),
			processor_account.clone(),
			10_000_000
		));

		assert_err!(
			AcurastProcessorManager::recover_funds(
				RuntimeOrigin::signed(manager_account),
				processor_account.clone(),
				alice_account_id(),
			),
			Error::<Test>::CallDeprecated
		);
		assert_eq!(Balances::balance(&processor_account), 10_000_000);
	});
}

#[test]
fn test_pair_with_manager_is_deprecated() {
	ExtBuilder.build().execute_with(|| {
		let (signer, manager_account) = generate_pair_account();
		let (_, processor_account) = generate_pair_account();
		let _ = Timestamp::set(RuntimeOrigin::none(), 1657363915010);
		let timestamp = 1657363915002u128;
		let signature = generate_signature(&signer, &manager_account, timestamp, 1);
		let update = ProcessorPairingFor::<Test>::new_with_proof(
			manager_account.clone(),
			timestamp,
			signature,
		);
		// The extrinsic is a permanently-disabled skeleton: it must reject any (even otherwise
		// valid) call and must not create a manager or a pairing.
		assert_err!(
			AcurastProcessorManager::pair_with_manager(
				RuntimeOrigin::signed(processor_account.clone()),
				update.clone(),
			),
			Error::<Test>::CallDeprecated
		);
		assert_eq!(None, AcurastProcessorManager::last_manager_id());
		assert_eq!(None, AcurastProcessorManager::manager_id_for_processor(&processor_account));
	});
}

#[test]
fn test_multi_pair_with_manager_is_deprecated() {
	ExtBuilder.build().execute_with(|| {
		let (signer, manager_account) = generate_pair_account();
		let (_, processor_account) = generate_pair_account();
		let _ = Timestamp::set(RuntimeOrigin::none(), 1657363915010);
		let timestamp = 1657363915002u128;
		let signature = generate_multi_signature(&signer, &manager_account, timestamp);
		let update = ProcessorPairingFor::<Test>::new_with_proof(
			manager_account.clone(),
			timestamp,
			signature,
		);
		// The extrinsic is a permanently-disabled skeleton: it must reject any (even otherwise
		// valid) call and must not create a manager or a pairing.
		assert_err!(
			AcurastProcessorManager::multi_pair_with_manager(
				RuntimeOrigin::signed(processor_account.clone()),
				update.clone(),
			),
			Error::<Test>::CallDeprecated
		);
		assert_eq!(None, AcurastProcessorManager::last_manager_id());
		assert_eq!(None, AcurastProcessorManager::manager_id_for_processor(&processor_account));
	});
}

#[test]
#[cfg(not(feature = "runtime-benchmarks"))]
fn test_onboard_validates_pairing_before_attestation() {
	ExtBuilder.build().execute_with(|| {
		let (signer, manager_account) = generate_pair_account();
		let _ = Timestamp::set(RuntimeOrigin::none(), 1657363915010);
		let timestamp = 1657363915002u128;
		// signed for counter 2 while the manager expects 1
		let signature = generate_signature(&signer, &manager_account, timestamp, 2);
		let pairing =
			ProcessorPairingFor::<Test>::new_with_proof(manager_account, timestamp, signature);
		// the mock validator panics on this chain, so it must not be reached
		let attestation_chain = acurast_common::AttestationChain {
			certificate_chain: vec![vec![0u8].try_into().unwrap()].try_into().unwrap(),
		};

		assert_err!(
			AcurastProcessorManager::onboard(
				RuntimeOrigin::signed(processor_account_id()),
				pairing,
				false,
				attestation_chain
			),
			Error::<Test>::InvalidPairingProof
		);
	});
}

#[test]
fn test_onboard() {
	ExtBuilder.build().execute_with(|| {
		let (signer, manager_account) = generate_pair_account();
		let processor_account = processor_account_id();
		let _ = Timestamp::set(RuntimeOrigin::none(), 1657363915010);
		let timestamp = 1657363915002u128;
		let signature = generate_signature(&signer, &manager_account, timestamp, 1);
		let pairing = ProcessorPairingFor::<Test>::new_with_proof(
			manager_account.clone(),
			timestamp,
			signature,
		);

		let attestation_chain = attestation_chain();

		assert_ok!(AcurastProcessorManager::onboard(
			RuntimeOrigin::signed(processor_account.clone()),
			pairing.clone(),
			false,
			attestation_chain
		));

		assert_eq!(Some(1), AcurastProcessorManager::last_manager_id());
		assert_eq!(Some(1), AcurastProcessorManager::manager_id_for_processor(&processor_account));
		assert_eq!(
			Some(manager_account.clone()),
			AcurastProcessorManager::lookup(&processor_account).map(|(account_id, _)| account_id)
		);
		assert!(AcurastProcessorManager::managed_processors(1, &processor_account).is_some());
		let last_events = events();
		assert_eq!(
			last_events[(last_events.len() - 2)..],
			vec![
				RuntimeEvent::AcurastProcessorManager(Event::ManagerCreated(manager_account, 1)),
				RuntimeEvent::AcurastProcessorManager(Event::ProcessorPaired(
					processor_account,
					pairing
				)),
			]
		);
	});
}

#[test]
fn test_advertise_for_success() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();

		assert_ok!(AcurastProcessorManager::advertise_for(
			RuntimeOrigin::signed(manager_account.clone()),
			processor_account.clone(),
			(),
		));

		let last_events = events();
		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::ProcessorAdvertisementV2(
				processor_account,
			)))
			.as_ref()
		);
	});
}

#[test]
fn test_advertise_for_failure() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = paired_manager_processor();
		let (manager_account, _) = paired_manager_processor();

		assert_err!(
			AcurastProcessorManager::advertise_for(
				RuntimeOrigin::signed(manager_account),
				processor_account.clone(),
				(),
			),
			Error::<Test>::ProcessorPairedWithAnotherManager,
		);
	});
}

#[test]
fn test_heartbeat_success() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = paired_manager_processor();

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());

		assert_ok!(AcurastProcessorManager::heartbeat(RuntimeOrigin::signed(
			processor_account.clone()
		)));

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_some());

		let last_events = events();
		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::ProcessorHeartbeat(
				processor_account
			)))
			.as_ref()
		);
	});
}

#[test]
fn test_heartbeat_failure() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = generate_pair_account();

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());

		assert_err!(
			AcurastProcessorManager::heartbeat(RuntimeOrigin::signed(processor_account.clone())),
			Error::<Test>::ProcessorHasNoManager,
		);

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());
	});
}

#[test]
fn test_heartbeat_with_version_success() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = paired_manager_processor();

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());
		assert!(AcurastProcessorManager::processor_version(&processor_account).is_none());

		let version = Version { platform: 0, build_number: 1 };
		assert_ok!(AcurastProcessorManager::heartbeat_with_version(
			RuntimeOrigin::signed(processor_account.clone()),
			version
		));

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_some());
		assert!(AcurastProcessorManager::processor_version(&processor_account).is_some());

		let last_events = events();
		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::ProcessorHeartbeatWithVersion(
				processor_account,
				version
			)))
			.as_ref()
		);
	});
}

#[test]
fn test_heartbeat_without_commit_refunds_to_no_commit_weight() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = paired_manager_processor();
		let origin = RuntimeOrigin::signed(processor_account);
		let version = Version { platform: 0, build_number: 1 };
		let x = 2;
		let no_commit = AcurastProcessorManager::heartbeat_weights(x).no_commit;
		let version_write = <Test as frame_system::Config>::DbWeight::get().writes(1);
		let metrics = || vec![(1u8, 1u128, 1u128); x as usize].try_into().unwrap();

		let first =
			AcurastProcessorManager::heartbeat_with_metrics(origin.clone(), version, metrics())
				.unwrap();
		assert_eq!(first.actual_weight, Some(no_commit));

		let repeat =
			AcurastProcessorManager::heartbeat_with_metrics(origin, version, metrics()).unwrap();
		assert_eq!(repeat.actual_weight, Some(no_commit - version_write));
	});
}

#[test]
fn test_heartbeat_with_version_failure() {
	ExtBuilder.build().execute_with(|| {
		let (_, processor_account) = generate_pair_account();

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());
		assert!(AcurastProcessorManager::processor_version(&processor_account).is_none());

		let version = Version { platform: 0, build_number: 1 };
		assert_err!(
			AcurastProcessorManager::heartbeat_with_version(
				RuntimeOrigin::signed(processor_account.clone()),
				version
			),
			Error::<Test>::ProcessorHasNoManager,
		);

		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_none());
		assert!(AcurastProcessorManager::processor_version(&processor_account).is_none());
	});
}

#[test]
fn insert_remove_binary_hash_success() {
	ExtBuilder.build().execute_with(|| {
		let hash = [1u8; 32];
		let version = Version { platform: 0, build_number: 1 };

		assert!(AcurastProcessorManager::known_binary_hash(version).is_none());

		assert_ok!(AcurastProcessorManager::update_binary_hash(
			RuntimeOrigin::root(),
			version,
			Some(hash.into())
		));

		assert!(AcurastProcessorManager::known_binary_hash(version).is_some());

		let last_events = events();
		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::BinaryHashUpdated(
				version,
				Some(hash.into())
			)))
			.as_ref()
		);

		assert_ok!(AcurastProcessorManager::update_binary_hash(
			RuntimeOrigin::root(),
			version,
			None,
		));

		assert!(AcurastProcessorManager::known_binary_hash(version).is_none());

		let last_events = events();
		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::BinaryHashUpdated(version, None)))
				.as_ref()
		);
	});
}

#[test]
fn insert_remove_binary_hash_failure() {
	ExtBuilder.build().execute_with(|| {
		let hash = [1u8; 32];
		let version = Version { platform: 0, build_number: 1 };

		assert!(AcurastProcessorManager::known_binary_hash(version).is_none());

		assert_err!(
			AcurastProcessorManager::update_binary_hash(
				RuntimeOrigin::signed(alice_account_id()),
				version,
				Some(hash.into())
			),
			BadOrigin
		);

		assert!(AcurastProcessorManager::known_binary_hash(version).is_none());

		assert_err!(
			AcurastProcessorManager::update_binary_hash(
				RuntimeOrigin::signed(alice_account_id()),
				version,
				None,
			),
			BadOrigin
		);
	});
}

#[test]
fn set_processor_update_info_success() {
	ExtBuilder.build().execute_with(|| {
        let (manager_account, processor_account) = paired_manager_processor();

        let hash = [1u8; 32];
        let version = Version {
            platform: 0,
            build_number: 1,
        };

        assert_ok!(AcurastProcessorManager::update_binary_hash(RuntimeOrigin::root(), version, Some(hash.into())));

        let binary_location: BinaryLocation = b"https://github.com/Acurast/acurast-processor-update/releases/download/processor-1.3.31/processor-1.3.31-devnet.apk".to_vec().try_into().unwrap();
        let update_info = UpdateInfo {
            version,
            binary_location,
        };

        assert_ok!(AcurastProcessorManager::set_processor_update_info(RuntimeOrigin::signed(manager_account.clone()), update_info.clone(), vec![processor_account.clone()].try_into().unwrap()));

        assert!(AcurastProcessorManager::processor_update_info(&processor_account).is_some());

        let last_events = events();
        assert_eq!(
            last_events.last(),
            Some(RuntimeEvent::AcurastProcessorManager(
                Event::ProcessorUpdateInfoSet(manager_account, update_info)
            )).as_ref()
        );
    });
}

#[test]
fn set_processor_update_info_failure_1() {
	ExtBuilder.build().execute_with(|| {
        let (manager_account, processor_account) = paired_manager_processor();

        let hash = [1u8; 32];
        let version = Version {
            platform: 0,
            build_number: 1,
        };

        assert_ok!(AcurastProcessorManager::update_binary_hash(RuntimeOrigin::root(), version, Some(hash.into())));

        let binary_location: BinaryLocation = b"https://github.com/Acurast/acurast-processor-update/releases/download/processor-1.3.31/processor-1.3.31-devnet.apk".to_vec().try_into().unwrap();
        let version = Version {
            platform: 0,
            build_number: 2,
        };
        let update_info = UpdateInfo {
            version,
            binary_location,
        };

        assert_err!(
            AcurastProcessorManager::set_processor_update_info(RuntimeOrigin::signed(manager_account.clone()), update_info.clone(), vec![processor_account].try_into().unwrap()),
            Error::<Test>::UnknownProcessorVersion,
        );
    });
}

#[test]
fn set_processor_update_info_failure_2() {
	ExtBuilder.build().execute_with(|| {
        let (manager_account, _) = paired_manager_processor();
        let (_, processor_account) = paired_manager_processor();

        let hash = [1u8; 32];
        let version = Version {
            platform: 0,
            build_number: 1,
        };

        assert_ok!(AcurastProcessorManager::update_binary_hash(RuntimeOrigin::root(), version, Some(hash.into())));

        let binary_location: BinaryLocation = b"https://github.com/Acurast/acurast-processor-update/releases/download/processor-1.3.31/processor-1.3.31-devnet.apk".to_vec().try_into().unwrap();
        let update_info = UpdateInfo {
            version,
            binary_location,
        };

        assert_err!(
            AcurastProcessorManager::set_processor_update_info(RuntimeOrigin::signed(manager_account.clone()), update_info.clone(), vec![processor_account].try_into().unwrap()),
            Error::<Test>::ProcessorPairedWithAnotherManager,
        );
    });
}

#[test]
fn set_processor_update_info_failure_3() {
	ExtBuilder.build().execute_with(|| {
        let (_, processor_account) = paired_manager_processor();

        let hash = [1u8; 32];
        let version = Version {
            platform: 0,
            build_number: 1,
        };

        assert_ok!(AcurastProcessorManager::update_binary_hash(RuntimeOrigin::root(), version, Some(hash.into())));

        let binary_location: BinaryLocation = b"https://github.com/Acurast/acurast-processor-update/releases/download/processor-1.3.31/processor-1.3.31-devnet.apk".to_vec().try_into().unwrap();
        let update_info = UpdateInfo {
            version,
            binary_location,
        };

        assert_err!(
            AcurastProcessorManager::set_processor_update_info(RuntimeOrigin::signed(alice_account_id()), update_info.clone(), vec![processor_account].try_into().unwrap()),
			Error::<Test>::ProcessorPairedWithAnotherManager,
        );
    });
}

#[test]
fn set_processor_update_info_failure_4() {
	ExtBuilder.build().execute_with(|| {
        let (manager_account, _) = paired_manager_processor();

        let hash = [1u8; 32];
        let version = Version {
            platform: 0,
            build_number: 1,
        };

        assert_ok!(AcurastProcessorManager::update_binary_hash(RuntimeOrigin::root(), version, Some(hash.into())));

        let binary_location: BinaryLocation = b"https://github.com/Acurast/acurast-processor-update/releases/download/processor-1.3.31/processor-1.3.31-devnet.apk".to_vec().try_into().unwrap();
        let update_info = UpdateInfo {
            version,
            binary_location,
        };

        assert_err!(
            AcurastProcessorManager::set_processor_update_info(RuntimeOrigin::signed(manager_account.clone()), update_info.clone(), vec![alice_account_id()].try_into().unwrap()),
            Error::<Test>::ProcessorHasNoManager,
        );
    });
}

#[test]
fn test_update_onboarding_settings() {
	ExtBuilder.build().execute_with(|| {
		let settings = OnboardingSettings::<BalanceFor<Test>> {
			funds: 100_000_000_000u128,
			max_funds: 1_000_000_000_000u128,
		};

		assert_ok!(AcurastProcessorManager::update_onboarding_settings(
			RuntimeOrigin::root(),
			Some(settings)
		));

		let last_events = events();

		assert_eq!(
			last_events.last(),
			Some(RuntimeEvent::AcurastProcessorManager(Event::OnboardingSettingsUpdated)).as_ref()
		);
	});
}

#[test]
fn test_onboarding_funds_account() {
	ExtBuilder.build().execute_with(|| {
		let funds_account = AcurastProcessorManager::onboarding_funds_account();
		let processor = generate_account(1);
		let manager = generate_account(2);
		assert_ok!(AcurastProcessorManager::update_onboarding_settings(
			RuntimeOrigin::root(),
			Some(OnboardingSettings { funds: 1_000, max_funds: 10_000 })
		));

		assert_eq!(
			None,
			AcurastProcessorManager::can_fund_processor_onboarding(&processor, &manager)
		);

		assert_ok!(Balances::force_set_balance(
			RuntimeOrigin::root(),
			funds_account.clone(),
			1_000_000
		));
		assert_eq!(
			Some((funds_account, 1_000)),
			AcurastProcessorManager::can_fund_processor_onboarding(&processor, &manager)
		);
	});
}

#[test]
fn test_onboarding_settings_migration() {
	ExtBuilder.build().execute_with(|| {
		StorageVersion::new(1).put::<AcurastProcessorManager>();
		unhashed::put(
			&crate::ProcessorOnboardingSettings::<Test>::hashed_key(),
			&(1_000u128, 10_000u128, alice_account_id()),
		);

		crate::migration::on_runtime_upgrade::<Test>();

		assert_eq!(
			Some(OnboardingSettings { funds: 1_000, max_funds: 10_000 }),
			AcurastProcessorManager::processor_onboarding_settings()
		);
		assert_eq!(StorageVersion::new(2), AcurastProcessorManager::on_chain_storage_version());
	});
}

#[test]
fn test_validate_processor_cleans_legacy_unpaired_processor() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_ok!(AcurastProcessorManager::heartbeat_with_version(
			RuntimeOrigin::signed(processor_account.clone()),
			Version { platform: 0, build_number: 1 }
		));
		let manager_id =
			AcurastProcessorManager::manager_id_for_processor(&processor_account).unwrap();
		crate::ManagedProcessors::<Test>::remove(manager_id, &processor_account);
		crate::ProcessorToManagerIdIndex::<Test>::remove(&processor_account);

		let post_info = Acurast::validate_processor(
			RuntimeOrigin::signed(manager_account.clone()),
			processor_account.clone(),
		)
		.unwrap();
		assert_eq!(Pays::No, post_info.pays_fee);
		assert_eq!(None, Acurast::stored_attestation(&processor_account));
		assert_eq!(None, AcurastProcessorManager::processor_last_seen(&processor_account));
		assert_eq!(None, AcurastProcessorManager::processor_version(&processor_account));

		assert_err!(
			Acurast::validate_processor(RuntimeOrigin::signed(manager_account), processor_account),
			pallet_acurast::Error::<Test>::NothingToCleanUp
		);
	});
}

#[test]
fn test_validate_processor_accepts_paired_processor_without_attestation() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_ok!(AcurastProcessorManager::heartbeat_with_version(
			RuntimeOrigin::signed(processor_account.clone()),
			Version { platform: 0, build_number: 1 }
		));
		pallet_acurast::StoredAttestation::<Test>::remove(&processor_account);

		// the mock only cleans up data of unpaired processors, the runtime also the compute and marketplace data
		assert_err!(
			Acurast::validate_processor(
				RuntimeOrigin::signed(manager_account),
				processor_account.clone()
			),
			pallet_acurast::Error::<Test>::NothingToCleanUp
		);
		assert!(AcurastProcessorManager::manager_id_for_processor(&processor_account).is_some());
		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_some());
	});
}

#[test]
fn test_validate_processor_keeps_pairing_of_revoked_processor() {
	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		assert_ok!(AcurastProcessorManager::heartbeat_with_version(
			RuntimeOrigin::signed(processor_account.clone()),
			Version { platform: 0, build_number: 1 }
		));

		assert_err!(
			Acurast::validate_processor(
				RuntimeOrigin::signed(manager_account.clone()),
				processor_account.clone()
			),
			pallet_acurast::Error::<Test>::ProcessorStillValid
		);

		let serial: pallet_acurast::SerialNumber = vec![1u8].try_into().unwrap();
		pallet_acurast::StoredAttestation::<Test>::mutate(&processor_account, |attestation| {
			attestation.as_mut().unwrap().cert_ids =
				vec![(Default::default(), serial.clone())].try_into().unwrap();
		});
		pallet_acurast::StoredRevokedCertificate::<Test>::insert(&serial, ());

		assert_ok!(Acurast::validate_processor(
			RuntimeOrigin::signed(manager_account),
			processor_account.clone()
		));
		assert_eq!(None, Acurast::stored_attestation(&processor_account));
		assert!(AcurastProcessorManager::manager_id_for_processor(&processor_account).is_some());
		assert!(AcurastProcessorManager::processor_last_seen(&processor_account).is_some());
	});
}

#[test]
fn test_set_management_endpoint_requires_existing_manager() {
	ExtBuilder.build().execute_with(|| {
		let stranger = bob_account_id();
		let endpoint: crate::Endpoint = b"https://endpoint.example".to_vec().try_into().unwrap();

		assert!(AcurastProcessorManager::set_management_endpoint(
			RuntimeOrigin::signed(stranger.clone()),
			Some(endpoint.clone())
		)
		.is_err());
		assert_eq!(None, AcurastProcessorManager::last_manager_id());
		assert!(<Test as crate::Config>::ManagerIdProvider::manager_id_for(&stranger).is_err());

		let (manager_id, _) =
			AcurastProcessorManager::do_get_or_create_manager_id(&stranger).unwrap();
		assert_ok!(AcurastProcessorManager::set_management_endpoint(
			RuntimeOrigin::signed(stranger.clone()),
			Some(endpoint.clone())
		));
		assert_eq!(Some(endpoint), ManagementEndpoint::<Test>::get(manager_id));
		assert_ok!(AcurastProcessorManager::set_management_endpoint(
			RuntimeOrigin::signed(stranger),
			None
		));
		assert_eq!(None, ManagementEndpoint::<Test>::get(manager_id));
	});
}

#[test]
fn test_onboard_fee_payer() {
	use crate::OnboardingProvider;

	ExtBuilder.build().execute_with(|| {
		let (manager_account, processor_account) = paired_manager_processor();
		let (_, new_manager) = generate_pair_account();
		let onboard: RuntimeCall = crate::Call::onboard {
			pairing: ProcessorPairingFor::<Test>::new(new_manager.clone()),
			multi: false,
			attestation_chain: attestation_chain(),
		}
		.into();
		let heartbeat: RuntimeCall = crate::Call::heartbeat {}.into();
		let fee_payer = <AcurastProcessorManager as OnboardingProvider<Test>>::fee_payer;

		assert_eq!(fee_payer(&processor_account, &onboard), processor_account);
		assert_eq!(fee_payer(&processor_account, &heartbeat), manager_account);
		assert_eq!(fee_payer(&processor_account_id(), &onboard), new_manager);
	});
}
