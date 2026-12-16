use frame_support::{
	sp_runtime::traits::Zero,
	storage::unhashed,
	traits::{GetStorageVersion, StorageVersion},
	weights::{Weight, WeightMeter},
	BoundedVec,
};
use sp_core::Get;

use super::*;

/// Storage version that removes zero [`JobBudgets`] entries.
const TARGET: StorageVersion = STORAGE_VERSION;

/// Benchmarked proof size of one [`JobBudgets`] entry, trie overhead included.
const ENTRY_PROOF_SIZE: u64 = 2507;

/// Weight of checking and possibly removing one [`JobBudgets`] entry.
pub(crate) fn entry_weight<T: Config>() -> Weight {
	T::DbWeight::get()
		.reads_writes(1, 1)
		.saturating_add(Weight::from_parts(0, ENTRY_PROOF_SIZE))
}

/// Fixed weight of a cleanup step besides the cursor read: the cursor write.
pub(crate) fn step_weight<T: Config>() -> Weight {
	T::DbWeight::get().writes(1)
}

/// Sets [`TARGET`] and schedules the zero [`JobBudgets`] cleanup on chains below it.
pub fn on_runtime_upgrade<T: Config>() -> Weight {
	if Pallet::<T>::on_chain_storage_version() >= TARGET {
		return T::DbWeight::get().reads(1);
	}
	TARGET.put::<Pallet<T>>();
	MigrationCursor::<T>::put(BoundedVec::new());
	T::DbWeight::get().reads_writes(1, 2)
}

/// Removes as many zero [`JobBudgets`] entries as `meter` allows while a cleanup is scheduled,
/// resuming from [`MigrationCursor`] and removing it once all entries were checked.
pub fn clear_zero_budgets<T: Config>(meter: &mut WeightMeter) {
	if meter.try_consume(T::DbWeight::get().reads(1)).is_err() {
		return;
	}
	let Some(cursor) = MigrationCursor::<T>::get() else {
		return;
	};
	let Some(limit) = meter
		.remaining()
		.saturating_sub(step_weight::<T>())
		.checked_div_per_component(&entry_weight::<T>())
		.filter(|limit| *limit > 0)
	else {
		return;
	};
	meter.consume(step_weight::<T>());

	if cursor.is_empty() {
		Pallet::<T>::deposit_event(Event::<T>::MigrationStarted);
	}
	let mut budgets = JobBudgets::<T>::iter_values();
	if !cursor.is_empty() {
		budgets.set_last_raw_key(cursor.into_inner());
	}
	let mut checked = 0u64;
	let mut finished = false;
	while checked < limit {
		let Some(amount) = budgets.next() else {
			finished = true;
			break;
		};
		if amount.is_zero() {
			unhashed::kill(budgets.last_raw_key());
		}
		checked += 1;
	}
	meter.consume(entry_weight::<T>().saturating_mul(checked));

	if finished {
		MigrationCursor::<T>::kill();
		Pallet::<T>::deposit_event(Event::<T>::MigrationCompleted);
	} else {
		MigrationCursor::<T>::put(
			BoundedVec::try_from(budgets.last_raw_key().to_vec()).unwrap_or_default(),
		);
	}
}
