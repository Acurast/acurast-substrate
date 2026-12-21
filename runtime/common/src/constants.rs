use frame_support::{parameter_types, PalletId};
use pallet_acurast_compute::MetricPoolName;
use sp_runtime::{FixedPointNumber, FixedU128};
use sp_std::prelude::*;

use crate::types::{Balance, BlockNumber};

// the base number of indivisible units for balances
pub const PICOUNIT: Balance = 1;
pub const NANOUNIT: Balance = 1_000;
pub const MICROUNIT: Balance = 1_000_000;
pub const MILLIUNIT: Balance = 1_000_000_000;
pub const UNIT: Balance = 1_000_000_000_000;
pub const KILOUNIT: Balance = 1_000_000_000_000_000;

/// This determines the average expected block time that we are targeting.
/// Blocks will be produced at a minimum duration defined by `SLOT_DURATION`.
/// `SLOT_DURATION` is picked up by `pallet_timestamp` which is in turn picked
/// up by `pallet_aura` to implement `fn slot_duration()`.
///
/// Change this to adjust the block time.
pub const MILLISECS_PER_BLOCK: u64 = 6000;

// NOTE: Currently it is not possible to change the slot duration after the chain has started.
//       Attempting to do so will brick block production.
pub const SLOT_DURATION: u64 = MILLISECS_PER_BLOCK;

// Time is measured by number of blocks.
pub const MINUTES: BlockNumber = 60_000 / (MILLISECS_PER_BLOCK as BlockNumber);
pub const HOURS: BlockNumber = MINUTES * 60;
pub const DAYS: BlockNumber = HOURS * 24;

/// Maximum number of blocks simultaneously accepted by the Runtime, not yet included into the
/// relay chain.
pub const UNINCLUDED_SEGMENT_CAPACITY: u32 = 3;
/// How many parachain blocks are processed by the relay chain per parent. Limits the number of
/// blocks authored per slot.
pub const BLOCK_PROCESSING_VELOCITY: u32 = 1;
/// Relay chain slot duration, in milliseconds.
pub const RELAY_CHAIN_SLOT_DURATION_MILLIS: u32 = 6000;

parameter_types! {
	pub const MainnetTokenConversionPalletId: PalletId = PalletId(*b"tcmaipid");
	pub const CanaryTokenConversionPalletId: PalletId = PalletId(*b"tccanpid");
	pub PoolMaxMetrics: Vec<(MetricPoolName, FixedU128)> = vec![
		(*b"v1_cpu_single_core______", FixedU128::saturating_from_integer(600_000_000u128)),
		(*b"v1_cpu_multi_core_______", FixedU128::saturating_from_integer(140_000_000u128)),
		(*b"v1_ram_total____________", FixedU128::saturating_from_integer(32u128 << 30)),
		(*b"v1_storage_avail________", FixedU128::saturating_from_integer(3_800_000_000_000u128)),
	];
}
