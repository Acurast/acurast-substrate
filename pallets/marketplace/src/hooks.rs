use core::iter::once;

use crate::*;
use frame_support::{ensure, pallet_prelude::*};
use pallet_acurast::{AllowedSourcesUpdate, JobHooks, JobRegistrationFor, StoredJobRegistration};

/// Upper bound of `StoredJobExecutionStatus` rows removed by `deregister_hook`.
pub const MAX_EXECUTION_STATUS_CLEANUP: u32 = 10;

impl<T: Config> JobHooks<T> for Pallet<T> {
	/// Registers a job in the marketplace by providing a [JobRegistration].
	/// If a job for the same `(accountId, script)` was previously registered, it will be overwritten.
	fn register_hook(
		job_id: &JobId<T::AccountId>,
		registration: &JobRegistrationFor<T>,
	) -> DispatchResultWithPostInfo {
		let e: <T as Config>::RegistrationExtra = registration.extra.clone().into();
		let requirements: JobRequirementsFor<T> = e.into();

		ensure!(
			registration.schedule.duration >= T::MinDuration::get(),
			Error::<T>::JobRegistrationDurationBelowMinimum
		);
		let execution_count = registration.schedule.execution_count();
		ensure!(
			execution_count <= MAX_EXECUTIONS_PER_JOB,
			Error::<T>::JobRegistrationScheduleExceedsMaximumExecutions
		);
		ensure!(execution_count > 0, Error::<T>::JobRegistrationScheduleContainsZeroExecutions);
		ensure!(
			registration.schedule.duration < registration.schedule.interval,
			Error::<T>::JobRegistrationDurationExceedsInterval
		);
		let now = Self::now()?;
		ensure!(registration.schedule.start_time >= now, Error::<T>::JobRegistrationStartInPast);
		ensure!(
			registration.schedule.start_time <= now.saturating_add(T::MaxStartWindow::get()),
			Error::<T>::JobRegistrationStartTooFarInFuture
		);
		ensure!(
			registration.schedule.max_start_delay <= T::MaxStartDelay::get(),
			Error::<T>::JobRegistrationMaxStartDelayExceeded
		);
		ensure!(
			registration.schedule.start_time <= registration.schedule.end_time,
			Error::<T>::JobRegistrationEndBeforeStart
		);
		ensure!(
			(registration.schedule.end_time - 1)
				.checked_add(registration.schedule.max_start_delay)
				.and_then(|end| end.checked_add(registration.schedule.duration))
				.is_some(),
			Error::<T>::CalculationOverflow
		);
		ensure!(requirements.slots > 0, Error::<T>::JobRegistrationZeroSlots);
		ensure!(
			requirements.slots as u32 <= <T as pallet_acurast::Config>::MaxSlots::get(),
			Error::<T>::TooManySlots
		);

		if let Some(job_status) = <StoredJobStatus<T>>::get(&job_id.0, job_id.1) {
			ensure!(job_status == JobStatus::Open, Error::<T>::JobRegistrationUnmodifiable);
		} else {
			<StoredJobStatus<T>>::insert(&job_id.0, job_id.1, JobStatus::default());
		}

		match requirements.assignment_strategy {
			AssignmentStrategy::Single(instant_match) => {
				if let Some(sources) = instant_match {
					// charged upfront via `register_hook_weight`, so the work meter is discarded here
					Self::process_matching(
						once(&crate::types::Match { job_id: job_id.clone(), sources }),
						None,
						&mut crate::types::MatchingWeightMeter::default(),
					)?;
				}
			},
			AssignmentStrategy::Competing => {
				// ensure the interval is big enough for matchings and acknowledgments to happen
				if registration.schedule.execution_count() > 1 {
					ensure!(
						registration.schedule.interval >= T::MatchingCompetingMinInterval::get(),
						Error::<T>::JobRegistrationIntervalBelowMinimum
					);
					// an execution must start before the next one can be matched
					ensure!(
						registration.schedule.max_start_delay
							<= registration
								.schedule
								.interval
								.saturating_sub(T::MatchingCompetingDueDelta::get()),
						Error::<T>::JobRegistrationMaxStartDelayExceeded
					);
				}
			},
		}

		// - lock only after all other steps succeeded without errors because locking reward is not revertable
		// - reward is understood per slot and execution, so calculate total_reward_amount first
		// - lock the complete reward inclusive the matcher share and potential gap to actual fee that will be refunded during job finalization
		T::RewardManager::lock_reward(job_id, Self::total_reward_amount(registration)?)?;

		Ok(().into())
	}

	/// An instant match is charged by its number of sources.
	fn register_hook_weight(registration: &JobRegistrationFor<T>) -> Weight {
		let e: <T as Config>::RegistrationExtra = registration.extra.clone().into();
		let requirements: JobRequirementsFor<T> = e.into();
		match requirements.assignment_strategy {
			AssignmentStrategy::Single(Some(sources)) => {
				<T as Config>::WeightInfo::instant_match(sources.len() as u32)
			},
			_ => Weight::zero(),
		}
	}

	/// Deregisters a job.
	///
	/// The final act of removing the job from [`StoredJobRegistration`] is the responsibility of the caller,
	/// since this storage point is owned by pallet_acurast.
	fn deregister_hook(job_id: &JobId<T::AccountId>) -> DispatchResultWithPostInfo {
		let job_status =
			<StoredJobStatus<T>>::get(&job_id.0, job_id.1).ok_or(Error::<T>::JobStatusNotFound)?;
		let registration = <StoredJobRegistration<T>>::get(&job_id.0, job_id.1)
			.ok_or(pallet_acurast::Error::<T>::JobRegistrationNotFound)?;

		<JobKeyIds<T>>::remove(job_id);

		let mut drained: u32 = 0;
		match job_status {
			JobStatus::Open => {
				T::MarketplaceHooks::finalize_job(job_id, T::RewardManager::refund(job_id)?)?;

				<StoredJobStatus<T>>::remove(&job_id.0, job_id.1);
				let _ = <StoredJobExecutionStatus<T>>::clear_prefix(
					job_id,
					MAX_EXECUTION_STATUS_CLEANUP,
					None,
				);
			},
			JobStatus::Matched | JobStatus::Assigned(_) => {
				let now = Self::now()?;

				// Pay reward to the processor and clear matching data
				for (processor, _) in <AssignedProcessors<T>>::drain_prefix(job_id) {
					drained += 1;
					// find assignment
					let assignment = <StoredMatches<T>>::take(&processor, job_id);

					if let Some(assignment) = assignment {
						let fee = assignment.fee_per_execution;
						match assignment.execution {
							ExecutionSpecifier::All => {
								if assignment.acknowledged {
									T::RewardManager::handle_reward(job_id, fee)?;
								}
							},
							ExecutionSpecifier::Index(index) => {
								let next_execution_index = registration
									.schedule
									.next_execution_index(assignment.start_delay, now);
								if assignment.acknowledged && index == next_execution_index {
									T::RewardManager::handle_reward(job_id, fee)?;
								}
								let running = <NextReportIndex<T>>::get(job_id, &processor)
									.is_some_and(|i| {
										Self::check_report_is_timely(
											&registration,
											&assignment,
											now,
											i,
										)
										.is_ok()
									});
								if running {
									T::RewardManager::handle_reward(job_id, fee)?;
								}
							},
						}
					}
				}

				// The job creator will only receive the amount that could not be divided between the acknowledged processors
				T::MarketplaceHooks::finalize_job(job_id, T::RewardManager::refund(job_id)?)?;

				<StoredJobStatus<T>>::remove(&job_id.0, job_id.1);
				let _ = <StoredJobExecutionStatus<T>>::clear_prefix(
					job_id,
					MAX_EXECUTION_STATUS_CLEANUP,
					None,
				);
			},
		}

		// Competing jobs keep entries from the previous execution's processors too.
		let removed_reports = <NextReportIndex<T>>::clear_prefix(
			job_id,
			2 * <T as pallet_acurast::Config>::MaxSlots::get(),
			None,
		)
		.unique;
		<JobMatcher<T>>::remove(job_id);

		Ok(Some(<T as Config>::WeightInfo::deregister_hook(drained, removed_reports)).into())
	}

	fn deregister_hook_weight() -> Weight {
		let max = 2 * <T as pallet_acurast::Config>::MaxSlots::get();
		<T as Config>::WeightInfo::deregister_hook(max, max)
	}

	/// Updates the allowed sources list of a [JobRegistration].
	fn update_allowed_sources_hook(
		_who: &T::AccountId,
		job_id: &JobId<T::AccountId>,
		_updates: &[AllowedSourcesUpdate<T::AccountId>],
	) -> DispatchResultWithPostInfo {
		let job_status =
			<StoredJobStatus<T>>::get(&job_id.0, job_id.1).ok_or(Error::<T>::JobStatusNotFound)?;

		let registration = <StoredJobRegistration<T>>::get(&job_id.0, job_id.1)
			.ok_or(pallet_acurast::Error::<T>::JobRegistrationNotFound)?;
		let e: <T as Config>::RegistrationExtra = registration.extra.clone().into();
		let requirements: JobRequirementsFor<T> = e.into();

		if let AssignmentStrategy::Single(_) = requirements.assignment_strategy {
			ensure!(job_status == JobStatus::Open, Error::<T>::JobRegistrationUnmodifiable);
		}

		Ok(().into())
	}
}
