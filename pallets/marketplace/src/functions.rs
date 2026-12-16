use acurast_common::{
	AdvertisementHandler, JobModules, MultiOrigin, OnProcessorInvalidated, OnProcessorUnpaired,
};
use frame_support::{
	dispatch::Pays, ensure, pallet_prelude::DispatchResult, sp_runtime::DispatchError,
	traits::IsSubType, BoundedVec,
};
use pallet_acurast::{
	utils::ensure_source_verified, IsFundableCall, JobId, JobRegistrationFor, StoredJobRegistration,
};
use reputation::{BetaParameters, BetaReputation, ReputationEngine};
use sp_core::Get;
use sp_std::prelude::*;

use crate::{
	Advertisement, AdvertisementFor, AssignedProcessors, AssignmentFor, Call, Config, Error,
	ExecutionSpecifier, NextReportIndex, Pallet, RewardManager, StoredAdvertisementRestriction,
	StoredAverageRewardV3, StoredMatches, StoredReputation,
};

impl<T: Config> Pallet<T> {
	pub fn do_advertise(
		processor: &T::AccountId,
		available_modules: Option<JobModules>,
		allowed_consumers: Option<BoundedVec<MultiOrigin<T::AccountId>, T::MaxAllowedConsumers>>,
	) -> DispatchResult {
		<StoredAdvertisementRestriction<T>>::mutate(processor, |r| {
			let restrictions = r.get_or_insert_default();
			if let Some(allowed_consumers) = allowed_consumers {
				restrictions.allowed_consumers =
					(!allowed_consumers.is_empty()).then_some(allowed_consumers);
			}
			if let Some(available_modules) = available_modules {
				restrictions.available_modules = available_modules;
			}
		});
		<StoredReputation<T>>::mutate(processor, |r| {
			if r.is_none() {
				*r = Some(BetaParameters::default());
			}
		});

		Ok(())
	}

	pub fn do_report(
		job_id: &JobId<T::AccountId>,
		processor: &T::AccountId,
	) -> Result<AssignmentFor<T>, DispatchError> {
		let assignment = Self::update_assignment(processor, job_id)?;

		let registration = <StoredJobRegistration<T>>::get(&job_id.0, job_id.1)
			.ok_or(pallet_acurast::Error::<T>::JobRegistrationNotFound)?;

		let (missing_reports, next_expected_report_index) =
			Self::update_next_report_index_on_report(
				job_id,
				processor,
				&registration,
				&assignment,
			)?;

		T::RewardManager::handle_reward(job_id, assignment.fee_per_execution)?;

		Self::do_update_reputation(processor, &assignment, 1, missing_reports)?;

		// if this is the last report, do cleanup
		if next_expected_report_index.is_none() {
			<StoredMatches<T>>::remove(processor, job_id);
			<AssignedProcessors<T>>::remove(job_id, processor);
		}

		Ok(assignment)
	}

	fn update_next_report_index_on_report(
		job_id: &JobId<T::AccountId>,
		processor: &T::AccountId,
		registration: &JobRegistrationFor<T>,
		assignment: &AssignmentFor<T>,
	) -> Result<(u64, Option<u64>), DispatchError> {
		let now = Self::now()?;
		let execution_index = registration
			.schedule
			.current_execution_index(assignment.start_delay, now)
			.unwrap_or(0);
		<NextReportIndex<T>>::try_mutate_exists(job_id, processor, |value| {
			let mut missing_reports = 0;
			let mut expected_report_index = (*value).unwrap_or(execution_index);
			// check if we already reported this execution.
			ensure!(execution_index >= expected_report_index, Error::<T>::ExecutionAlreadyReported);
			let is_report_timely =
				Self::check_report_is_timely(registration, assignment, now, expected_report_index)
					.is_ok();

			if !is_report_timely {
				Self::check_report_is_timely(registration, assignment, now, execution_index)?;
				missing_reports = execution_index.saturating_sub(expected_report_index);
				expected_report_index = execution_index;
			}

			match assignment.execution {
				ExecutionSpecifier::All => {
					let next_expected_report_index = expected_report_index + 1;

					*value = if next_expected_report_index < assignment.sla.total {
						Some(next_expected_report_index)
					} else {
						None
					};
				},
				ExecutionSpecifier::Index(index) => {
					*value = if expected_report_index < index { Some(index) } else { None };
				},
			}

			Ok::<_, DispatchError>((missing_reports, *value))
		})
	}

	pub(crate) fn check_report_is_timely(
		registration: &JobRegistrationFor<T>,
		assignment: &AssignmentFor<T>,
		now: u64,
		execution_index: u64,
	) -> Result<(), DispatchError> {
		let execution_start_time =
			registration.schedule.nth_start_time(assignment.start_delay, execution_index);

		if execution_start_time.is_none() {
			return Err(Error::<T>::ReportOutsideSchedule.into());
		}

		let execution_start_time = execution_start_time.unwrap();
		ensure!(now >= execution_start_time, Error::<T>::ReportOutsideSchedule);
		let report_max_time = execution_start_time
			.saturating_add(registration.schedule.duration)
			.saturating_add(T::ReportTolerance::get());
		ensure!(now < report_max_time, Error::<T>::ReportOutsideSchedule);
		Ok(())
	}

	fn update_assignment(
		processor: &T::AccountId,
		job_id: &JobId<T::AccountId>,
	) -> Result<AssignmentFor<T>, DispatchError> {
		Ok(<StoredMatches<T>>::try_mutate(
			processor,
			job_id,
			|a| -> Result<AssignmentFor<T>, Error<T>> {
				if let Some(assignment) = a.as_mut() {
					// CHECK that job is assigned
					ensure!(assignment.acknowledged, Error::<T>::CannotReportWhenNotAcknowledged);

					// CHECK that we don't accept more reports than expected
					ensure!(
						assignment.sla.met < assignment.sla.total,
						Error::<T>::MoreReportsThanExpected
					);

					assignment.sla.met += 1;
					Ok(assignment.to_owned())
				} else {
					Err(Error::<T>::ReportFromUnassignedSource)
				}
			},
		)?)
	}

	pub(crate) fn do_update_reputation(
		processor: &T::AccountId,
		assignment: &AssignmentFor<T>,
		successes: u64,
		missing_reports: u64,
	) -> Result<(), DispatchError> {
		if ensure_source_verified::<T>(processor).is_ok() {
			// skip reputation update if reward is 0
			if assignment.fee_per_execution > 0u8.into() {
				let average_reward = <StoredAverageRewardV3<T>>::get().unwrap_or_default();

				let mut beta_params =
					<StoredReputation<T>>::get(processor).ok_or(Error::<T>::ReputationNotFound)?;

				beta_params = BetaReputation::update(
					beta_params,
					successes,
					missing_reports,
					assignment.fee_per_execution,
					average_reward.into(),
				)
				.ok_or(Error::<T>::CalculationOverflow)?;

				<StoredReputation<T>>::insert(
					processor,
					BetaParameters { r: beta_params.r, s: beta_params.s },
				);
			}
		}
		Ok(())
	}

	/// Free of charge only if every listed job had its assignment removed, so no-op items cannot
	/// ride along for free.
	pub(crate) fn do_cleanup_assignments(
		processor: &T::AccountId,
		job_ids: &[JobId<T::AccountId>],
	) -> Result<Pays, DispatchError> {
		let now = Self::now()?;
		let mut removed: u32 = 0;
		for job_id in job_ids {
			if Self::do_cleanup_assignment(processor, job_id, now)? {
				removed = removed.saturating_add(1);
			}
		}
		Ok(if removed > 0 && removed as usize == job_ids.len() { Pays::No } else { Pays::Yes })
	}

	/// Returns whether the assignment was removed.
	pub(crate) fn do_cleanup_assignment(
		processor: &T::AccountId,
		job_id: &JobId<T::AccountId>,
		now: u64,
	) -> Result<bool, DispatchError> {
		let Some(assignment) = <StoredMatches<T>>::get(processor, job_id) else {
			return Ok(false);
		};
		let stale = <StoredJobRegistration<T>>::get(&job_id.0, job_id.1)
			.is_none_or(|job| assignment.is_invalid(&job.schedule, now, T::ReportTolerance::get()));
		if stale {
			<StoredMatches<T>>::remove(processor, job_id);
			<AssignedProcessors<T>>::remove(job_id, processor);
		}
		Ok(stale)
	}
}

impl<T: Config> IsFundableCall<T::RuntimeCall> for Pallet<T>
where
	T::RuntimeCall: IsSubType<Call<T>>,
{
	fn is_fundable_call(call: &T::RuntimeCall) -> bool {
		let Some(call) = T::RuntimeCall::is_sub_type(call) else {
			return false;
		};
		matches!(
			call,
			Call::advertise { .. }
				| Call::acknowledge_match { .. }
				| Call::acknowledge_execution_match { .. }
				| Call::report { .. }
				| Call::cleanup_assignments { .. }
				| Call::update_available_modules { .. }
		)
	}

	fn is_manager_fundable_call(call: &T::RuntimeCall) -> bool {
		// The marketplace processor-lifecycle calls a manager sponsors are exactly the
		// reserve-fundable ones; there are no additional manager-only marketplace calls.
		Self::is_fundable_call(call)
	}
}

impl<T: Config> Pallet<T> {
	/// Removes the processor's advertisement, reputation and up to `MaxMatchesPerProcessor` matches.
	fn clear_processor(processor: &T::AccountId) -> bool {
		let mut cleared = <StoredAdvertisementRestriction<T>>::take(processor).is_some();
		cleared |= <StoredReputation<T>>::take(processor).is_some();
		let limit = T::MaxMatchesPerProcessor::get();
		let mut removed: u32 = 0;
		for (job_id, _) in <StoredMatches<T>>::drain_prefix(processor) {
			<AssignedProcessors<T>>::remove(&job_id, processor);
			<NextReportIndex<T>>::remove(&job_id, processor);
			removed = removed.saturating_add(1);
			if removed >= limit {
				break;
			}
		}
		cleared || removed > 0
	}
}

impl<T: Config> OnProcessorUnpaired<T::AccountId> for Pallet<T> {
	fn processor_unpaired(processor: &T::AccountId, _former_manager: &T::AccountId) {
		Self::clear_processor(processor);
	}
}

impl<T: Config> OnProcessorInvalidated<T::AccountId> for Pallet<T> {
	fn processor_invalidated(processor: &T::AccountId) -> bool {
		Self::clear_processor(processor)
	}
}

impl<T: Config> AdvertisementHandler<T::AccountId, AdvertisementFor<T>, T::MaxAllowedConsumers>
	for Pallet<T>
{
	fn update_allowed_consumers(
		processor: &T::AccountId,
		allowed_consumers: BoundedVec<MultiOrigin<T::AccountId>, T::MaxAllowedConsumers>,
	) -> DispatchResult {
		Self::do_advertise(processor, None, Some(allowed_consumers))
	}

	fn advertise_for(
		processor: &T::AccountId,
		advertisement: AdvertisementFor<T>,
	) -> DispatchResult {
		let Advertisement { allowed_consumers, available_modules, .. } = advertisement;
		Self::do_advertise(processor, Some(available_modules), allowed_consumers)
	}
}
