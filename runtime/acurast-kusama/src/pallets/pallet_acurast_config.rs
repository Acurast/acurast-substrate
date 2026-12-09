use acurast_runtime_common::{
	barrier::Barrier,
	types::{
		AcurastProcessorInfoProvider, EnvKeyMaxSize, EnvValueMaxSize, ExtraFor, MaxAllowedSources,
		MaxEnvVars, MaxSlots, MaxVersions,
	},
	weight,
};

#[cfg(feature = "runtime-benchmarks")]
use crate::benchmarking;
use crate::{
	AcurastCompute, AcurastMarketplace, AcurastP2p, AcurastPalletId, AcurastProcessorManager,
	BundleIds, CorePackageNames, CoreSignatureDigests, EnsureCouncilOrRoot, LitePackageNames,
	LiteSignatureDigests, PackageNames, Runtime, SignatureDigests,
};

/// Runtime configuration for pallet_acurast.
impl pallet_acurast::Config for Runtime {
	type RegistrationExtra = ExtraFor<Self>;
	type MaxAllowedSources = MaxAllowedSources;
	type MaxCertificateRevocationListUpdates = frame_support::traits::ConstU32<10>;
	type MaxSlots = MaxSlots;
	type PalletId = AcurastPalletId;
	type MaxEnvVars = MaxEnvVars;
	type EnvKeyMaxSize = EnvKeyMaxSize;
	type EnvValueMaxSize = EnvValueMaxSize;
	type KeyAttestationBarrier = Barrier<
		Self,
		PackageNames,
		SignatureDigests,
		CorePackageNames,
		LitePackageNames,
		CoreSignatureDigests,
		LiteSignatureDigests,
		BundleIds,
	>;
	type UnixTime = pallet_timestamp::Pallet<Runtime>;
	type JobHooks = pallet_acurast_marketplace::Pallet<Runtime>;
	type ProcessorVersion = pallet_acurast::Version;
	type ProcessorInfoProvider = AcurastProcessorInfoProvider<Self>;
	type OnProcessorInvalidated =
		(AcurastProcessorManager, AcurastCompute, AcurastMarketplace, AcurastP2p);
	type MaxVersions = MaxVersions;
	type UpdateOrigin = EnsureCouncilOrRoot;
	type WeightInfo = weight::pallet_acurast::WeightInfo<Self>;
	#[cfg(feature = "runtime-benchmarks")]
	type BenchmarkHelper = benchmarking::AcurastBenchmarkHelper;
}
