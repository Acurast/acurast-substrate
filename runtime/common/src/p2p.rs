//! Runtime side of the P2P pallet, shared by the runtimes that include it.

use core::marker::PhantomData;

use pallet_acurast_p2p::EndpointId;
use parity_scale_codec::Encode;
use sp_std::prelude::*;

/// Processors for the P2P pallet: accounts with an accepted, unrevoked attestation (Android key
/// attestation or Apple device attestation).
///
/// Expiry is not checked, as in the rest of the chain, which checks it only at onboarding: a
/// paired processor whose attestation expired is still a processor, keeps its single endpoint
/// without deposit and can replace it.
pub struct AttestedProcessors<Runtime>(PhantomData<Runtime>);

impl<Runtime: pallet_acurast::Config> pallet_acurast_p2p::ProcessorInfoProvider<Runtime::AccountId>
	for AttestedProcessors<Runtime>
{
	fn is_attested_processor(who: &Runtime::AccountId) -> bool {
		pallet_acurast::utils::ensure_source_verified::<Runtime>(who).is_ok()
	}
}

/// The body of `P2pApi::assignment_notices`: the endpoints of the processors that jobs were
/// matched to in the current block, each with the SCALE-encoded ids of those jobs.
///
/// Only processors that still have to acknowledge are included. On an execution match the job's
/// other assigned processors, matched for earlier executions, have nothing to acknowledge.
///
/// Runtime API only, never call it from on-chain code: it reads the block's events with
/// `read_events_no_consensus`, which during block execution would add every event to the proof
/// of validity.
pub fn assignment_notices<Runtime>() -> Vec<(EndpointId, Vec<Vec<u8>>)>
where
	Runtime: pallet_acurast_marketplace::Config + pallet_acurast_p2p::Config,
	<Runtime as frame_system::Config>::RuntimeEvent:
		TryInto<pallet_acurast_marketplace::Event<Runtime>>,
{
	use pallet_acurast_marketplace::{AssignedProcessors, Event, StoredMatches};

	let matched_jobs = frame_system::Pallet::<Runtime>::read_events_no_consensus().filter_map(
		|record| match record.event.try_into() {
			Ok(Event::JobRegistrationMatchedV2(job_id) | Event::JobExecutionMatchedV2(job_id)) => {
				Some(job_id)
			},
			_ => None,
		},
	);
	let assignments = matched_jobs.flat_map(|job_id| {
		let job = job_id.encode();
		AssignedProcessors::<Runtime>::iter_key_prefix(&job_id)
			.filter(move |processor| {
				StoredMatches::<Runtime>::get(processor, &job_id)
					.is_some_and(|assignment| !assignment.acknowledged)
			})
			.map(move |processor| (processor, job.clone()))
	});
	pallet_acurast_p2p::Pallet::<Runtime>::assignment_notices(assignments)
}
