use core::marker::PhantomData;
use frame_support::{
	migrations::VersionedMigration,
	traits::{Get, UncheckedOnRuntimeUpgrade},
	weights::Weight,
	BoundedVec,
};
use sp_std::prelude::*;

use crate::{Config, Metric, MetricPoolLookup, MetricPoolMaxMetrics, MetricPoolName, Pallet};

/// Sets the maximum metric of each existing pool named in `Maxima`.
pub struct InitPoolMaxMetrics<T, I, Maxima>(PhantomData<(T, I, Maxima)>);

impl<T: Config<I>, I: 'static, Maxima: Get<Vec<(MetricPoolName, Metric)>>> UncheckedOnRuntimeUpgrade
	for InitPoolMaxMetrics<T, I, Maxima>
{
	fn on_runtime_upgrade() -> Weight {
		let maxima = Maxima::get();
		let reads = maxima.len() as u64;
		let by_pool_id = maxima
			.into_iter()
			.filter_map(|(name, max)| Some((<MetricPoolLookup<T, I>>::get(name)?, max)))
			.collect::<Vec<_>>();
		<MetricPoolMaxMetrics<T, I>>::put(BoundedVec::truncate_from(by_pool_id));
		T::DbWeight::get().reads_writes(reads, 1)
	}
}

pub type V12<T, I, Maxima> = VersionedMigration<
	11,
	12,
	InitPoolMaxMetrics<T, I, Maxima>,
	Pallet<T, I>,
	<T as frame_system::Config>::DbWeight,
>;
