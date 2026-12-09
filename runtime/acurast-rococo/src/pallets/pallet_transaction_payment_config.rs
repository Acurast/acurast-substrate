use frame_support::weights::ConstantMultiplier;
use polkadot_runtime_common::SlowAdjustingFeeUpdate;

use acurast_runtime_common::types::{Balance, IsFundable, TransactionCharger};

use crate::{
	AcurastMarketplace, AcurastP2p, AcurastProcessorManager, Balances, OperationalFeeMultiplier,
	Runtime, RuntimeEvent, TransactionByteFee, WeightToFee,
};

/// Runtime configuration for pallet_transaction_payment.
impl pallet_transaction_payment::Config for Runtime {
	type RuntimeEvent = RuntimeEvent;
	type OnChargeTransaction = TransactionCharger<
		Balances,
		(),
		IsFundable<Self, AcurastProcessorManager, IsFundable<Self, AcurastMarketplace, AcurastP2p>>,
		AcurastProcessorManager,
	>;
	type WeightToFee = WeightToFee;
	type LengthToFee = ConstantMultiplier<Balance, TransactionByteFee>;
	type FeeMultiplierUpdate = SlowAdjustingFeeUpdate<Self>;
	type OperationalFeeMultiplier = OperationalFeeMultiplier;
	type WeightInfo =
		acurast_runtime_common::weight::pallet_transaction_payment::WeightInfo<Runtime>;
}
