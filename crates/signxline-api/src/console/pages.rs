use super::*;
use crate::envelopes::Gathered;
use crate::pages::{self as images, Failed, PageScope};
use serde::Deserialize;
use signxline_core::geometry::PageBox;
use signxline_core::page_image::{APP_WIDTHS, ImageRule, plan};
use signxline_store::{Account, SourceState, TabKind, TabOrigin};
use std::collections::BTreeMap;

/// Pages that one window describes at most.
const WINDOW: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PageQuery {
    document_id: u32,
    start: u32,
}

#[derive(Serialize)]
pub(super) struct WindowInfo {
    pages: Vec<PageInfo>,
}

/// A page as it is displayed. Its size already has the rotation in it.
#[derive(Serialize)]
struct PageInfo {
    number: u32,
    width: f64,
    height: f64,
    /// The image widths there are. None for a page too long for any.
    widths: Vec<u32>,
    placements: Vec<PlacementInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlacementInfo {
    id: String,
    /// `ordinary`, `anchor` or `imported`.
    source: &'static str,
    /// The text that an `anchor` one was placed at.
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<String>,
    person_id: String,
    kind: &'static str,
    label: String,
    r#box: Place,
}

#[derive(Serialize)]
struct Place {
    x: i64,
    y: i64,
    width: u32,
    height: u32,
}

/// A text that was looked for in the files and isn't there.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Missing {
    id: String,
    person_id: String,
    query: String,
    kind: &'static str,
    /// The preparation failed for want of a text. This may be the one.
    required: bool,
}

fn kind(of: TabKind) -> &'static str {
    match of {
        TabKind::Tab(t) => t.type_name(),
        TabKind::Radio => "radio",
    }
}

pub(super) fn missing(gathered: &Gathered) -> Vec<Missing> {
    let error = gathered.fresh.prep.preparation_error.as_ref();
    let failed = error.is_some_and(|(code, _)| code == "ANCHOR_TAB_STRING_NOT_FOUND");
    let mut all = Vec::new();
    for row in &gathered.sources {
        let required = match row.state {
            SourceState::Absent => false,
            SourceState::Pending if failed && !row.anchor.ignore_if_not_present => true,
            _ => continue,
        };
        all.push(Missing {
            id: row.source_id.to_string(),
            person_id: row.recipient_id.to_string(),
            query: row.anchor.text.clone(),
            kind: kind(row.tab_type),
            required,
        });
    }
    all
}

/// The widths at which the renderer keeps to its limits.
fn widths(page: &PageBox) -> Vec<u32> {
    let fits = |width: &u32| {
        let rule = ImageRule {
            max_width: Some(*width),
            ..ImageRule::default()
        };
        plan(page, &rule).width == *width
    };
    APP_WIDTHS.into_iter().filter(fits).collect()
}

/// The displayed pages of a prepared document, and the revision that covers
/// their bytes and sizes.
async fn prepared(
    ctx: &mut Context<'_>,
    operation: Operation,
    id: EnvelopeId,
    document: u32,
) -> Result<(Gathered, Account, Vec<PageBox>, String), ApiError> {
    let writer = read::open(ctx, operation, id).await?;
    let target = crate::write::Target::new(ctx.state, &writer, id, None);
    let mut gathered = Gathered::read_in(ctx.tx, &target)
        .await?
        .ok_or(ApiError::Busy)?;
    let info = preparation::preparation(ctx.state, &gathered, None);
    let known = info.into_iter().find(|d| d.id == document.to_string());
    let known = known.ok_or(ApiError::ResourceNotFound)?;
    if known.state != "ready" {
        return Err(ApiError::ResourceNotFound);
    }
    let pages = gathered.pages.remove(&document).unwrap_or_default();
    let boxes = crate::write::page_boxes(&pages);
    Ok((gathered, writer.account.clone(), boxes, known.revision))
}

fn query<T: serde::de::DeserializeOwned>(ctx: &Context<'_>) -> Result<T, ApiError> {
    let read = axum::extract::Query::try_from_uri(ctx.uri);
    read.map(|q| q.0)
        .map_err(|_| ApiError::InvalidRequestParameter)
}

pub(super) async fn page_window(
    ctx: &mut Context<'_>,
    input: read::Id,
) -> Result<WindowInfo, ApiError> {
    let asked: PageQuery = query(ctx)?;
    if asked.start == 0 {
        return Err(ApiError::InvalidRequestParameter);
    }
    let document = asked.document_id;
    let (gathered, _, boxes, _) =
        prepared(ctx, Operation::Pages(input), input.id, document).await?;
    let mut placed = BTreeMap::<u32, Vec<PlacementInfo>>::new();
    for tab in gathered.tabs {
        let (Some(at), true) = (tab.position, tab.document_id == Some(document)) else {
            continue;
        };
        let (source, query) = match tab.origin {
            TabOrigin::Fixed => ("ordinary", None),
            TabOrigin::Anchor { source_id } => {
                let mut sources = gathered.sources.iter();
                let row = sources.find(|s| s.source_id == source_id);
                ("anchor", row.map(|s| s.anchor.text.clone()))
            }
            TabOrigin::Transform { .. } => ("imported", None),
        };
        placed.entry(at.page).or_default().push(PlacementInfo {
            id: tab.tab_id.to_string(),
            source,
            query,
            person_id: tab.recipient_id.to_string(),
            kind: kind(tab.tab_type),
            label: tab.label,
            r#box: Place {
                x: at.x,
                y: at.y,
                width: at.width,
                height: at.height,
            },
        });
    }
    let shown = boxes.iter().skip(asked.start as usize - 1).take(WINDOW);
    let pages = shown.map(|page| PageInfo {
        number: page.number,
        width: page.width,
        height: page.height,
        widths: widths(page),
        placements: placed.remove(&page.number).unwrap_or_default(),
    });
    Ok(WindowInfo {
        pages: pages.collect(),
    })
}

/// A page image whose request was checked, to be rendered while no
/// transaction is open.
pub(super) struct ImageRequest {
    account: Account,
    envelope: EnvelopeId,
    asked: ImageQuery,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ImageQuery {
    document_id: u32,
    page: u32,
    width: u32,
    revision: String,
}

/// Checks the request, before the page is rendered and again before the image
/// leaves: the rights or the document may have changed.
pub(super) async fn image(
    ctx: &mut Context<'_>,
    input: read::Id,
) -> Result<ImageRequest, ApiError> {
    let asked: ImageQuery = query(ctx)?;
    let (_, account, boxes, revision) =
        prepared(ctx, Operation::Image(input), input.id, asked.document_id).await?;
    if asked.revision != revision {
        return Err(ApiError::RevisionChanged);
    }
    let page = boxes.iter().find(|p| p.number == asked.page);
    let page = page.ok_or(ApiError::ResourceNotFound)?;
    if !widths(page).contains(&asked.width) {
        return Err(ApiError::InvalidRequestParameter);
    }
    Ok(ImageRequest {
        account,
        envelope: input.id,
        asked,
    })
}

impl ImageRequest {
    pub async fn render(self, state: &ApiState) -> Result<Response, ApiError> {
        let ImageQuery {
            document_id,
            page,
            width,
            ..
        } = self.asked;
        let scope = PageScope::full_account_view(self.envelope);
        let made =
            images::page_image_of(state, &self.account, scope, document_id, page, width).await;
        match made {
            Ok(response) => Ok(response),
            Err(Failed::Busy) => Ok(images::busy()),
            Err(Failed::Api(e)) => Err(e),
        }
    }
}
