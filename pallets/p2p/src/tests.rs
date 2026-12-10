use frame_support::{assert_noop, assert_ok};
use parity_scale_codec::Encode;
use sp_core::Pair;

use crate::{mock::*, *};

fn register(who: u8, seed: u8) -> frame_support::dispatch::DispatchResult {
	let who = account(who);
	P2p::register_endpoint(RuntimeOrigin::signed(who.clone()), endpoint_id(seed), proof(seed, &who))
}

fn reserved(who: u8) -> u64 {
	Balances::reserved_balance(account(who))
}

#[test]
fn storage_starts_empty() {
	new_test_ext().execute_with(|| {
		assert!(Endpoints::<Test>::get(account(1)).is_empty());
		assert_eq!(EndpointOwner::<Test>::get([1; 32]), None);
		assert_eq!(RelayNodeCount::<Test>::get(), 0);
	});
}

#[test]
fn only_processors_register_until_the_deposit_is_set() {
	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::kill();

		// Refused before the proof is checked.
		let who = account(1);
		assert_noop!(
			P2p::register_endpoint(RuntimeOrigin::signed(who), endpoint_id(10), [0; 64]),
			Error::<Test>::RegistrationClosed
		);
		set_processor(account(2));
		assert_ok!(register(2, 20));

		assert_ok!(P2p::set_endpoint_deposit(RuntimeOrigin::root(), Some(10)));
		assert_ok!(register(1, 10));
		assert_eq!(reserved(1), 10);

		// The Council can close it again.
		assert_ok!(P2p::set_endpoint_deposit(RuntimeOrigin::root(), None));
		System::assert_last_event(Event::EndpointDepositSet { amount: None }.into());
		assert_noop!(register(1, 11), Error::<Test>::RegistrationClosed);
	});
}

#[test]
fn register_endpoint_reserves_deposit() {
	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::put(10);

		assert_ok!(register(1, 10));

		assert_eq!(Endpoints::<Test>::get(account(1)).to_vec(), vec![endpoint_id(10)]);
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), Some(account(1)));
		assert_eq!(reserved(1), 10);
		System::assert_last_event(
			Event::EndpointRegistered { who: account(1), id: endpoint_id(10) }.into(),
		);
	});
}

#[test]
fn register_endpoint_rejects_invalid_proofs() {
	new_test_ext().execute_with(|| {
		let who = account(1);
		let origin = || RuntimeOrigin::signed(who.clone());

		// Signed by another key.
		assert_noop!(
			P2p::register_endpoint(origin(), endpoint_id(10), proof(11, &who)),
			Error::<Test>::InvalidProof
		);
		// Signed for another account: a proof cannot be reused by someone else.
		assert_noop!(
			P2p::register_endpoint(origin(), endpoint_id(10), proof(10, &account(2))),
			Error::<Test>::InvalidProof
		);
		// Signed for another network.
		let other_chain = acurast_p2p_proto::hash::register_proof_message(&[7; 32], &who.encode());
		assert_noop!(
			P2p::register_endpoint(
				origin(),
				endpoint_id(10),
				endpoint_key(10).sign(&other_chain).0
			),
			Error::<Test>::InvalidProof
		);
	});
}

#[test]
fn register_endpoint_rejects_taken_endpoints() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 10));
		assert_noop!(register(1, 10), Error::<Test>::AlreadyRegistered);
		assert_noop!(register(2, 10), Error::<Test>::OwnedByOtherAccount);

		RelayNodes::<Test>::insert(
			endpoint_id(20),
			RelayNode {
				url: b"https://relay.example.com".to_vec().try_into().unwrap(),
				quic_port: Some(7842),
				country: 756,
				operator: account(9),
			},
		);
		assert_noop!(register(1, 20), Error::<Test>::EndpointIsRelay);
	});
}

#[test]
fn register_endpoint_respects_limit_and_balance() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 10));
		assert_ok!(register(1, 11));
		assert_ok!(register(1, 12));
		assert_noop!(register(1, 13), Error::<Test>::TooManyEndpoints);

		EndpointDeposit::<Test>::put(10);
		// Account 3 holds only 5.
		assert!(register(3, 14).is_err());
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(14)), None);
	});
}

#[test]
fn processor_has_one_endpoint_without_deposit() {
	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::put(10);
		set_processor(account(1));

		assert_ok!(register(1, 10));
		assert_eq!(reserved(1), 0);

		// A new registration replaces the previous endpoint.
		assert_ok!(register(1, 11));
		assert_eq!(Endpoints::<Test>::get(account(1)).to_vec(), vec![endpoint_id(11)]);
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), None);
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(11)), Some(account(1)));
	});
}

#[test]
fn processor_registration_releases_deposits_of_earlier_endpoints() {
	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::put(10);
		assert_ok!(register(1, 10));
		assert_ok!(register(1, 11));
		assert_eq!(reserved(1), 20);

		set_processor(account(1));
		assert_ok!(register(1, 12));

		assert_eq!(Endpoints::<Test>::get(account(1)).to_vec(), vec![endpoint_id(12)]);
		assert_eq!(reserved(1), 0);
	});
}

/// iOS processors sign extrinsics with their App Attest P-256 key (`P256WithAuthData`); their
/// account is the hash of that key.
#[test]
fn ios_processor_registers_endpoint() {
	use acurast_p256_crypto::{core::p256, MultiSignature, MultiSigner};
	use sp_runtime::traits::{Dispatchable, IdentifyAccount, Verify};

	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::put(10);
		let key = p256::Pair::from_seed(&[9; 32]);
		let who = MultiSigner::from(key.public()).into_account();
		set_processor(who.clone());

		let call =
			RuntimeCall::P2p(Call::register_endpoint { id: endpoint_id(1), proof: proof(1, &who) });
		// The assertion signs the authenticator data followed by the 32-byte signing payload.
		let payload = sp_io::hashing::blake2_256(&call.encode());
		let auth_data = vec![7u8; 37];
		let signed = sp_io::hashing::sha2_256(&[auth_data.as_slice(), &payload].concat());
		let signature = MultiSignature::P256WithAuthData(
			key.sign(&signed),
			auth_data.try_into().unwrap(),
			None,
		);
		assert!(signature.verify(&payload[..], &who));

		assert_ok!(call.dispatch(RuntimeOrigin::signed(who.clone())));
		assert_eq!(Endpoints::<Test>::get(&who).to_vec(), vec![endpoint_id(1)]);
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(1)), Some(who.clone()));
		assert_eq!(Balances::reserved_balance(&who), 0);
	});
}

#[test]
fn remove_endpoint_unreserves_the_original_deposit() {
	new_test_ext().execute_with(|| {
		EndpointDeposit::<Test>::put(10);
		assert_ok!(register(1, 10));
		// A later change of the deposit does not affect existing registrations.
		EndpointDeposit::<Test>::put(50);

		assert_ok!(P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(10)));

		assert!(!Endpoints::<Test>::contains_key(account(1)));
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), None);
		assert_eq!(reserved(1), 0);
		System::assert_last_event(
			Event::EndpointRemoved { who: account(1), id: endpoint_id(10) }.into(),
		);
	});
}

#[test]
fn remove_endpoint_only_by_owner() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 10));
		assert_noop!(
			P2p::remove_endpoint(RuntimeOrigin::signed(account(2)), endpoint_id(10)),
			Error::<Test>::NotEndpointOwner
		);
		assert_noop!(
			P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(11)),
			Error::<Test>::NotEndpointOwner
		);
	});
}

fn relay(url: &str) -> RelayNode<AccountId> {
	RelayNode {
		url: url.as_bytes().to_vec().try_into().unwrap(),
		quic_port: Some(7842),
		country: 756,
		operator: account(9),
	}
}

fn set(id: u8, url: &str) -> RelayNodeUpdate<AccountId> {
	RelayNodeUpdate::Set { id: [id; 32], node: relay(url) }
}

fn remove(id: u8) -> RelayNodeUpdate<AccountId> {
	RelayNodeUpdate::Remove { id: [id; 32] }
}

fn update_relays(
	updates: Vec<RelayNodeUpdate<AccountId>>,
) -> frame_support::dispatch::DispatchResult {
	P2p::update_relay_nodes(RuntimeOrigin::root(), updates.try_into().unwrap())
}

#[test]
fn update_relay_nodes_adds_replaces_and_removes() {
	new_test_ext().execute_with(|| {
		assert_ok!(update_relays(vec![
			set(1, "https://a.example.com"),
			set(2, "https://b.example.com")
		]));
		assert_eq!(RelayNodeCount::<Test>::get(), 2);
		System::assert_last_event(
			Event::RelayNodesUpdated { ids: vec![[1; 32], [2; 32]].try_into().unwrap() }.into(),
		);

		// Replacing an existing relay does not change the count.
		assert_ok!(update_relays(vec![set(1, "https://a2.example.com:8443")]));
		assert_eq!(RelayNodeCount::<Test>::get(), 2);
		assert_eq!(RelayNodes::<Test>::get([1; 32]), Some(relay("https://a2.example.com:8443")));

		assert_ok!(update_relays(vec![remove(2)]));
		assert_eq!(RelayNodeCount::<Test>::get(), 1);
		assert_eq!(RelayNodes::<Test>::get([2; 32]), None);
		System::assert_last_event(
			Event::RelayNodesUpdated { ids: vec![[2; 32]].try_into().unwrap() }.into(),
		);
	});
}

#[test]
fn update_relay_nodes_requires_update_origin() {
	new_test_ext().execute_with(|| {
		assert_noop!(
			P2p::update_relay_nodes(
				RuntimeOrigin::signed(account(1)),
				vec![set(1, "https://a.example.com")].try_into().unwrap()
			),
			sp_runtime::DispatchError::BadOrigin
		);
	});
}

#[test]
fn update_relay_nodes_rejects_invalid_updates() {
	new_test_ext().execute_with(|| {
		for url in [
			"http://a.example.com",
			"https://",
			"https://a.example.com/path",
			"https://a b.com",
			"https://é.com",
			"https://:443",
			"https://a.example.com:",
			"https://a.example.com:0",
			"https://a.example.com:65536",
			"https://a.example.com:44x",
			"https://user@a.example.com",
			"https://a.example.com?x",
			"https://a.example.com#x",
		] {
			assert_noop!(update_relays(vec![set(1, url)]), Error::<Test>::InvalidRelayUrl);
		}
		assert_noop!(update_relays(vec![remove(1)]), Error::<Test>::RelayNodeNotFound);
		assert_ok!(update_relays(vec![set(1, "https://a.example.com:8443")]));

		// An endpoint registered by an account cannot become a relay.
		assert_ok!(register(1, 10));
		assert_noop!(
			P2p::update_relay_nodes(
				RuntimeOrigin::root(),
				vec![RelayNodeUpdate::Set {
					id: endpoint_id(10),
					node: relay("https://a.example.com")
				}]
				.try_into()
				.unwrap()
			),
			Error::<Test>::EndpointIsRegistered
		);
	});
}

#[test]
fn update_relay_nodes_is_all_or_nothing_and_respects_the_limit() {
	new_test_ext().execute_with(|| {
		assert_ok!(update_relays(vec![
			set(1, "https://a.example.com"),
			set(2, "https://b.example.com"),
			set(3, "https://c.example.com"),
		]));
		assert_noop!(
			update_relays(vec![set(4, "https://d.example.com")]),
			Error::<Test>::TooManyRelayNodes
		);
		// A valid update followed by an invalid one changes nothing.
		assert_noop!(update_relays(vec![remove(1), remove(9)]), Error::<Test>::RelayNodeNotFound);
		// Removing one and adding one in the same call stays within the limit.
		assert_ok!(update_relays(vec![remove(1), set(4, "https://d.example.com")]));
		assert_eq!(RelayNodeCount::<Test>::get(), 3);
	});
}

#[test]
fn settings_require_update_origin() {
	new_test_ext().execute_with(|| {
		let signed = RuntimeOrigin::signed(account(1));
		assert_noop!(
			P2p::set_endpoint_deposit(signed, Some(10)),
			sp_runtime::DispatchError::BadOrigin
		);
	});
}

#[test]
fn set_endpoint_deposit_applies_to_new_registrations() {
	new_test_ext().execute_with(|| {
		assert_ok!(P2p::set_endpoint_deposit(RuntimeOrigin::root(), Some(10)));
		assert_eq!(EndpointDeposit::<Test>::get(), Some(10));
		System::assert_last_event(Event::EndpointDepositSet { amount: Some(10) }.into());

		assert_ok!(register(1, 10));
		assert_eq!(reserved(1), 10);
	});
}

#[test]
fn roles_follow_chain_state() {
	new_test_ext().execute_with(|| {
		assert_eq!(P2p::roles(&endpoint_id(10)), Roles::empty());

		assert_ok!(register(1, 10));
		assert_eq!(P2p::roles(&endpoint_id(10)), Roles::REGISTERED);

		set_processor(account(2));
		assert_ok!(register(2, 11));
		assert_eq!(P2p::roles(&endpoint_id(11)), Roles::REGISTERED | Roles::PROCESSOR);

		set_manager(account(1));
		assert_eq!(P2p::roles(&endpoint_id(10)), Roles::REGISTERED | Roles::MANAGER);

		assert_ok!(update_relays(vec![set(1, "https://a.example.com")]));
		assert_eq!(P2p::roles(&[1; 32]), Roles::RELAY);
		assert_eq!(P2p::relay_nodes(), vec![([1; 32], relay("https://a.example.com"))]);

		// Removal on chain revokes the role.
		assert_ok!(P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(10)));
		assert_eq!(P2p::roles(&endpoint_id(10)), Roles::empty());
	});
}

#[test]
fn roles_flags() {
	let roles = Roles::REGISTERED | Roles::PROCESSOR;
	assert!(roles.contains(Roles::PROCESSOR));
	assert!(!roles.contains(Roles::REGISTERED | Roles::RELAY));
	assert!(roles.intersects(Roles::REGISTERED | Roles::RELAY));
	assert!(!Roles::RELAY.intersects(Roles::REGISTERED | Roles::MANAGER));
}

#[test]
fn only_endpoint_registration_is_paid_by_the_manager() {
	use acurast_common::IsFundableCall;

	let register = RuntimeCall::P2p(Call::register_endpoint { id: [1; 32], proof: [0; 64] });
	let remove = RuntimeCall::P2p(Call::remove_endpoint { id: [1; 32] });
	let relays = RuntimeCall::P2p(Call::update_relay_nodes { updates: Default::default() });

	assert!(<P2p as IsFundableCall<RuntimeCall>>::is_manager_fundable_call(&register));
	assert!(!<P2p as IsFundableCall<RuntimeCall>>::is_manager_fundable_call(&remove));
	assert!(!<P2p as IsFundableCall<RuntimeCall>>::is_manager_fundable_call(&relays));
	// The manager's onboarding funds cover the registration, not the other calls.
	assert!(<P2p as IsFundableCall<RuntimeCall>>::is_fundable_call(&register));
	assert!(!<P2p as IsFundableCall<RuntimeCall>>::is_fundable_call(&remove));
	assert!(!<P2p as IsFundableCall<RuntimeCall>>::is_fundable_call(&relays));
}

#[test]
fn assignment_notices_group_jobs_by_endpoint() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 1));
		assert_ok!(register(1, 2));
		assert_ok!(register(2, 3));

		let notices = P2p::assignment_notices([
			(account(1), vec![10]),
			(account(2), vec![10]),
			(account(2), vec![11]),
			(account(2), vec![11]),
			// No endpoint: no notice.
			(account(3), vec![12]),
		]);

		let mut expected = vec![
			(endpoint_id(1), vec![vec![10]]),
			(endpoint_id(2), vec![vec![10]]),
			(endpoint_id(3), vec![vec![10], vec![11]]),
		];
		expected.sort();
		assert_eq!(notices, expected);
	});
}

#[test]
fn unpairing_a_processor_removes_its_endpoints() {
	use acurast_common::OnProcessorUnpaired;

	new_test_ext().execute_with(|| {
		set_processor(account(1));
		assert_ok!(register(1, 10));

		<P2p as OnProcessorUnpaired<AccountId>>::processor_unpaired(&account(1), &account(9));

		assert!(Endpoints::<Test>::get(account(1)).is_empty());
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), None);
		assert_eq!(P2p::roles(&endpoint_id(10)), Roles::empty());
		System::assert_last_event(
			Event::EndpointRemoved { who: account(1), id: endpoint_id(10) }.into(),
		);
	});
}

#[test]
fn assignment_notices_are_capped_per_endpoint() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 1));
		let jobs =
			(0..=acurast_p2p_proto::MAX_NOTICE_JOBS as u32).map(|i| (account(1), i.encode()));

		let notices = P2p::assignment_notices(jobs);

		assert_eq!(notices[0].1.len(), acurast_p2p_proto::MAX_NOTICE_JOBS);
	});
}

#[test]
fn invalidating_a_processor_removes_only_its_processor_endpoints() {
	use acurast_common::OnProcessorInvalidated;

	new_test_ext().execute_with(|| {
		set_processor(account(1));
		assert_ok!(register(1, 10));

		assert!(<P2p as OnProcessorInvalidated<AccountId>>::processor_invalidated(&account(1)));

		assert!(Endpoints::<Test>::get(account(1)).is_empty());
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), None);
		// Nothing left to clean up.
		assert!(!<P2p as OnProcessorInvalidated<AccountId>>::processor_invalidated(&account(1)));
	});
}

#[test]
fn processor_cleanup_keeps_endpoints_registered_by_non_processors() {
	use acurast_common::{OnProcessorInvalidated, OnProcessorUnpaired};

	new_test_ext().execute_with(|| {
		// One endpoint without deposit and one with: both stay, and so does the deposit.
		assert_ok!(register(1, 10));
		assert_ok!(P2p::set_endpoint_deposit(RuntimeOrigin::root(), Some(10)));
		assert_ok!(register(1, 11));
		assert_eq!(EndpointReserve::<Test>::get(endpoint_id(10)), Some(0));

		assert!(!<P2p as OnProcessorInvalidated<AccountId>>::processor_invalidated(&account(1)));
		<P2p as OnProcessorUnpaired<AccountId>>::processor_unpaired(&account(1), &account(9));

		assert_eq!(
			Endpoints::<Test>::get(account(1)).to_vec(),
			vec![endpoint_id(10), endpoint_id(11)]
		);
		assert_eq!(EndpointOwner::<Test>::get(endpoint_id(10)), Some(account(1)));
		assert_eq!(reserved(1), 10);

		// Removing them still works as before.
		assert_ok!(P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(10)));
		assert_ok!(P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(11)));
		assert_eq!(reserved(1), 0);
		assert_eq!(EndpointReserve::<Test>::get(endpoint_id(10)), None);
	});
}

#[test]
fn removed_endpoints_are_read_from_the_block_events() {
	new_test_ext().execute_with(|| {
		assert_ok!(register(1, 10));
		assert_ok!(register(1, 11));
		assert_ok!(P2p::remove_endpoint(RuntimeOrigin::signed(account(1)), endpoint_id(10)));
		assert_ok!(update_relays(vec![
			set(1, "https://a.example.com"),
			set(2, "https://b.example.com")
		]));
		assert_ok!(update_relays(vec![remove(2)]));

		assert_eq!(P2p::removed_endpoints(), vec![endpoint_id(10), [1; 32], [2; 32], [2; 32]]);

		// Exactly the removals are indexed, for nodes to skip blocks without any.
		assert_eq!(System::event_topics(P2p::removal_topic()).len(), 3);

		// Events are per block.
		System::reset_events();
		assert!(P2p::removed_endpoints().is_empty());
		assert_ok!(register(1, 12));
		assert!(System::event_topics(P2p::removal_topic()).is_empty());
	});
}
