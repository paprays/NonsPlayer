use super::*;

fn terminal(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Cancelled
            | ErrorCode::StaleContext
            | ErrorCode::DeadlineExceeded
            | ErrorCode::RateLimited
    )
}

fn same_recording(original: &MusicTrack, candidate: &MusicTrack) -> bool {
    let title = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let artist = |text: &str| {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let artists = |track: &MusicTrack| {
        let mut names: Vec<_> = if track.artists.is_empty() {
            vec![artist(&track.artist)]
        } else {
            track
                .artists
                .iter()
                .map(|credit| artist(&credit.name))
                .collect()
        };
        names.sort();
        names.dedup();
        names
    };
    let expected = artists(original);
    let name = title(&candidate.title);
    !name.is_empty()
        && !expected.is_empty()
        && expected.iter().all(|name| !name.is_empty())
        && expected == artists(candidate)
        && candidate.unavailable_reason.is_none()
        && original.duration_ms > 0
        && candidate.duration_ms > 0
        && original.duration_ms.abs_diff(candidate.duration_ms)
            <= 2000.min(original.duration_ms / 100)
        && std::iter::once(&original.title)
            .chain(&original.aliases)
            .any(|alias| title(alias) == name)
}

impl AdapterManager {
    pub(super) async fn resolve_provider_attempt(
        &self,
        entry: Arc<ProviderEntry>,
        context: RequestContext,
        request: &ResourceRequest,
        origin: Option<(Arc<Entry>, RequestContext)>,
        generation: u64,
        diagnostic: &diagnostics::Attempt<'_>,
    ) -> MusicResult<(Arc<ResourceTicket>, MusicTrack)> {
        let mut last = match self
            .resolve_provider_inner(
                entry.clone(),
                context.clone(),
                request,
                origin.clone(),
                generation,
                diagnostic,
            )
            .await
        {
            Ok(ticket) => return Ok((ticket, request.track.clone())),
            Err(error) if entry.adapter.descriptor().automatic_match && !terminal(error.code) => {
                error
            }
            Err(error) => return Err(error),
        };
        if request.track.duration_ms == 0
            || request.track.title.trim().is_empty()
            || request.track.artist.trim().is_empty()
        {
            return Err(last);
        }
        // shortcut: inspect one five-result page per platform, expand when verified matches are missed.
        for platform in &entry.adapter.descriptor().search_platforms {
            let search = ResourceSearchRequest {
                platform: platform.clone(),
                keyword: format!("{} {}", request.track.title, request.track.artist),
                page: PageRequest {
                    cursor: None,
                    limit: 5,
                },
            };
            diagnostic.stage("provider_match", "no_verified_recording");
            let page = match self
                .search_resource_provider_inner(
                    &entry,
                    &context,
                    &entry.adapter.descriptor().id,
                    &search,
                )
                .await
            {
                Ok(page) => page,
                Err(error) if terminal(error.code) => return Err(error),
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            for track in page.items {
                if track.reference == request.track.reference
                    || !same_recording(&request.track, &track)
                {
                    continue;
                }
                let matched = ResourceRequest {
                    track: track.clone(),
                    preferred_quality: request.preferred_quality.clone(),
                    allow_downgrade: request.allow_downgrade,
                };
                match self
                    .resolve_provider_inner(
                        entry.clone(),
                        context.clone(),
                        &matched,
                        origin.clone(),
                        generation,
                        diagnostic,
                    )
                    .await
                {
                    Ok(ticket) => return Ok((ticket, track)),
                    Err(error) if terminal(error.code) => return Err(error),
                    Err(error) => last = error,
                }
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nons_music_adapter_sdk::identity::MusicCredit;

    #[test]
    fn rejects_covers_other_versions_unknown_durations_and_extra_singers() {
        let mut original = super::super::tests::request().track;
        original.title = "猫リセット".into();
        original.aliases = vec!["猫重置".into()];
        original.artist = "ずっと真夜中でいいのに。".into();
        original.duration_ms = 246300;
        let mut candidate = original.clone();
        candidate.reference.source = SourceId::try_from("kuwo".to_owned()).unwrap();
        candidate.unavailable_reason = None;
        candidate.duration_ms = 247000;
        assert!(same_recording(&original, &candidate));
        candidate.title = "猫重置".into();
        assert!(same_recording(&original, &candidate));
        candidate.artist = "hanser".into();
        assert!(!same_recording(&original, &candidate));
        candidate.artist = original.artist.clone();
        candidate.title = "猫リセット (Live)".into();
        candidate.aliases = original.aliases.clone();
        assert!(!same_recording(&original, &candidate));
        candidate.title = original.title.clone();
        candidate.duration_ms = 281000;
        assert!(!same_recording(&original, &candidate));
        candidate.duration_ms = 0;
        assert!(!same_recording(&original, &candidate));
        candidate.duration_ms = 247000;
        candidate.artists = vec![
            MusicCredit {
                name: original.artist.clone(),
                reference: None,
            },
            MusicCredit {
                name: "hanser".into(),
                reference: None,
            },
        ];
        assert!(!same_recording(&original, &candidate));
        candidate.artists.clear();
        candidate.unavailable_reason = Some(ErrorCode::PermissionDenied);
        assert!(!same_recording(&original, &candidate));
    }
}
