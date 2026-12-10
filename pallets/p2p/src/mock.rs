use std::cell::RefCell;

use frame_support::{derive_impl, traits::ConstU32};
use frame_system::EnsureRoot;
use parity_scale_codec::Encode;
use sp_core::{ed25519, Pair};
use sp_runtime::{traits::IdentityLookup, AccountId32, BuildStorage};

use crate::{self as pallet_acurast_p2p, EndpointId, ManagerInfoProvider, ProcessorInfoProvider};

pub type AccountId = AccountId32;
type Block = frame_system::mocking::MockBlock<Test>;

pub fn account(id: u8) -> AccountId {
	[id; 32].into()
}

frame_support::construct_runtime!(
	pub enum Test {
		System: frame_system,
		Balances: pallet_balances,
		P2p: pallet_acurast_p2p,
	}
);

#[derive_impl(frame_system::config_preludes::TestDefaultConfig)]
impl frame_system::Config for Test {
	type AccountId = AccountId;
	type Lookup = IdentityLookup<Self::AccountId>;
	type Block = Block;
	type AccountData = pallet_balances::AccountData<u64>;
}

#[derive_impl(pallet_balances::config_preludes::TestDefaultConfig)]
impl pallet_balances::Config for Test {
	type AccountStore = System;
}

thread_local! {
	static MANAGERS: RefCell<Vec<AccountId>> = const { RefCell::new(Vec::new()) };
	static PROCESSORS: RefCell<Vec<AccountId>> = const { RefCell::new(Vec::new()) };
}

/// Marks `who` as an attested processor.
pub fn set_processor(who: AccountId) {
	PROCESSORS.with(|p| {
		let mut p = p.borrow_mut();
		if !p.contains(&who) {
			p.push(who);
		}
	});
}

pub struct MockProcessorInfo;

impl ProcessorInfoProvider<AccountId> for MockProcessorInfo {
	fn is_attested_processor(who: &AccountId) -> bool {
		PROCESSORS.with(|p| p.borrow().contains(who))
	}
}

/// Marks `who` as a manager.
pub fn set_manager(who: AccountId) {
	MANAGERS.with(|m| m.borrow_mut().push(who));
}

pub struct MockManagerInfo;

impl ManagerInfoProvider<AccountId> for MockManagerInfo {
	fn is_manager(who: &AccountId) -> bool {
		MANAGERS.with(|m| m.borrow().contains(who))
	}
}

impl pallet_acurast_p2p::Config for Test {
	type Currency = Balances;
	type MaxEndpointsPerAccount = ConstU32<3>;
	type MaxRelayNodes = ConstU32<3>;
	type MaxRelayUpdates = ConstU32<3>;
	type UpdateOrigin = EnsureRoot<AccountId>;
	type ProcessorInfo = MockProcessorInfo;
	type ManagerInfo = MockManagerInfo;
	type WeightInfo = ();
	#[cfg(feature = "runtime-benchmarks")]
	type BenchmarkHelper = ();
}

#[cfg(feature = "runtime-benchmarks")]
impl crate::BenchmarkHelper<Test> for () {
	fn funded_account(index: u32) -> AccountId {
		let who = account(100u32.saturating_add(index) as u8);
		let _ = Balances::force_set_balance(RuntimeOrigin::root(), who.clone(), 1_000_000);
		who
	}

	fn setup_processor(who: &AccountId) {
		set_processor(who.clone());
	}
}

pub fn new_test_ext() -> sp_io::TestExternalities {
	let mut t = frame_system::GenesisConfig::<Test>::default().build_storage().unwrap();
	pallet_balances::GenesisConfig::<Test> {
		balances: vec![(account(1), 1_000), (account(2), 1_000), (account(3), 5)],
		..Default::default()
	}
	.assimilate_storage(&mut t)
	.unwrap();

	let mut ext = sp_io::TestExternalities::new(t);
	// Endpoint keys of the benchmarks are generated in the keystore.
	ext.register_extension(sp_keystore::KeystoreExt::new(
		sp_keystore::testing::MemoryKeystore::new(),
	));
	ext.execute_with(|| {
		System::set_block_number(1);
		// Registration open with a zero deposit; the tests of closed registration clear it.
		crate::EndpointDeposit::<Test>::put(0);
	});
	ext
}

/// Endpoint key derived from `seed`.
pub fn endpoint_key(seed: u8) -> ed25519::Pair {
	ed25519::Pair::from_seed(&[seed; 32])
}

pub fn endpoint_id(seed: u8) -> EndpointId {
	endpoint_key(seed).public().0
}

/// Valid registration proof of the endpoint `seed` for `who` on the test chain.
pub fn proof(seed: u8, who: &AccountId) -> [u8; 64] {
	let genesis: [u8; 32] = System::block_hash(0).into();
	let message = acurast_p2p_proto::hash::register_proof_message(&genesis, &who.encode());
	endpoint_key(seed).sign(&message).0
}
