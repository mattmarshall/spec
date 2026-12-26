//! spec-layout — the `LayoutService` server behind spec's console navigation.
//!
//! Copied from fastverk's `fastverk-layout` crate (rev 875823d0eb32) on 2026-12-26 so
//! that spec builds without access to a private repository. The two copies are
//! independent, but the WIRE CONTRACT is still shared: the fastverk console calls
//! `/fastverk.plugin.v1.LayoutService/*`, so the proto package keeps that name and
//! must not be renamed along with the crate.
//!
//! Every fastverk plugin is a gRPC service instance implementing the uniform
//! `fastverk.plugin.v1.LayoutService` so the console (botnoc) composes each plugin's
//! OWN section nav. This crate compiles the
//! NavTree + LayoutService contract once and provides a ready server, so a plugin
//! declares its section subtree and serves it in one line:
//!
//! The SERVICE is fastverk's own (0.1.0 renamed it out of `meridian.ui.v1`, which it
//! never matched on the wire); the PAYLOAD types it carries are canonical
//! `meridian.ui.v1` bytes. See proto/fastverk/plugin/v1/layout_service.proto.
//!
//! ```ignore
//! use spec_layout::{leaf, StaticLayout};
//! server.add_service(
//!     StaticLayout::new(vec![
//!         leaf("repos", "Repos"),
//!         leaf("issues", "Issues"),
//!     ])
//!     .into_server(),
//! );
//! ```
//!
//! The panel ids MUST match the plugin's PanelBundle so the renderer resolves each
//! leaf to its PanelDescriptor. Group nodes (`group(...)`) express tab groups.

pub mod proto {
    // Pre-generated tonic/prost code (see proto_gen.rs) — the crate ships PURE, so
    // no consumer (cargo or bazel crate_universe) needs protoc or a build.rs.
    include!("proto_gen.rs");
}

use std::pin::Pin;
use std::sync::Arc;

use prost::Message;
use tokio_stream::{wrappers::ReceiverStream, Stream};
use tonic::{Request, Response, Status};

use proto::layout_service_server::{LayoutService, LayoutServiceServer};
pub use proto::{
    GetNavTreeRequest, GetPanelRequest, GetViewRequest, NavNode, NavTree, PanelResponse,
    ViewResponse,
};

/// A `LayoutService` that serves a fixed, pre-built section subtree — the common
/// case (a plugin's nav is known from its panel set). Build the `roots` once at
/// startup and register the server.
pub struct StaticLayout {
    roots: Vec<NavNode>,
    panels: Option<Arc<Vec<u8>>>,
    views: Vec<View>,
}

impl StaticLayout {
    /// The plugin's section child nodes (leaves / tab groups), in display order.
    pub fn new(roots: Vec<NavNode>) -> Self {
        Self {
            roots,
            panels: None,
            views: Vec::new(),
        }
    }

    /// Attach the plugin's compiled meridian PanelBundle bytes (the same bytes the
    /// HTTP facade serves at `/panels.binpb`) so `GetPanel` can resolve a panel by
    /// id. Without it, `GetPanel` returns `NOT_FOUND`.
    pub fn with_panels(mut self, panels: Option<Arc<Vec<u8>>>) -> Self {
        self.panels = panels;
        self
    }

    /// Register authored composed pages. `GetView`/`WatchView` serve an authored
    /// view by id (its slots' panels lifted from the bundle) in preference to
    /// synthesizing a tabbed view from a nav group — this is how a plugin ships a
    /// bespoke non-tabbed layout (stacked dashboard, two-column, …). Pair each with
    /// a `view_leaf(id, label)` in the nav so it's reachable.
    pub fn with_views(mut self, views: Vec<View>) -> Self {
        self.views = views;
        self
    }

    pub fn into_server(self) -> LayoutServiceServer<Self> {
        LayoutServiceServer::new(self)
    }
}

#[tonic::async_trait]
impl LayoutService for StaticLayout {
    async fn get_nav_tree(
        &self,
        _request: Request<GetNavTreeRequest>,
    ) -> Result<Response<NavTree>, Status> {
        Ok(Response::new(NavTree {
            roots: self.roots.clone(),
        }))
    }

    async fn get_panel(
        &self,
        request: Request<GetPanelRequest>,
    ) -> Result<Response<PanelResponse>, Status> {
        let panel_id = request.into_inner().panel_id;
        let bundle: &[u8] = match &self.panels {
            Some(b) => b,
            None => return Err(Status::not_found("plugin ships no panel bundle")),
        };
        match extract_panel(bundle, &panel_id) {
            Some(panel_bundle) => Ok(Response::new(PanelResponse { panel_bundle })),
            None => Err(Status::not_found(format!("no panel '{panel_id}' in bundle"))),
        }
    }

    async fn get_view(
        &self,
        request: Request<GetViewRequest>,
    ) -> Result<Response<ViewResponse>, Status> {
        let view_id = request.into_inner().view_id;
        Ok(Response::new(self.view(&view_id)?))
    }

    type WatchNavTreeStream = Pin<Box<dyn Stream<Item = Result<NavTree, Status>> + Send>>;

    async fn watch_nav_tree(
        &self,
        _request: Request<GetNavTreeRequest>,
    ) -> Result<Response<Self::WatchNavTreeStream>, Status> {
        let tree = NavTree {
            roots: self.roots.clone(),
        };
        Ok(Response::new(once_then_hold(Ok(tree))))
    }

    type WatchViewStream = Pin<Box<dyn Stream<Item = Result<ViewResponse, Status>> + Send>>;

    async fn watch_view(
        &self,
        request: Request<GetViewRequest>,
    ) -> Result<Response<Self::WatchViewStream>, Status> {
        let view_id = request.into_inner().view_id;
        Ok(Response::new(once_then_hold(self.view(&view_id))))
    }
}

impl StaticLayout {
    /// Resolve `view_id` to a ViewDescriptor response (shared by GetView +
    /// WatchView). An authored view (`with_views`) wins; otherwise a nav GROUP of
    /// the same id is synthesized into a tabbed view of its panels.
    fn view(&self, view_id: &str) -> Result<ViewResponse, Status> {
        let bundle_bytes: &[u8] = match &self.panels {
            Some(b) => b,
            None => return Err(Status::not_found("plugin ships no panel bundle")),
        };
        let bundle =
            WireBundle::decode(bundle_bytes).map_err(|_| Status::internal("bad panel bundle"))?;

        if let Some(v) = self.views.iter().find(|v| v.id == view_id) {
            let slots: Vec<(&str, &str, Column)> = v
                .slots
                .iter()
                .map(|s| (s.panel_id.as_str(), s.label.as_str(), s.column))
                .collect();
            return encode_view(&v.id, &v.title, v.layout, &slots, &bundle)
                .map(|view_descriptor| ViewResponse { view_descriptor })
                .ok_or_else(|| {
                    Status::not_found(format!("authored view '{view_id}' has no resolvable panels"))
                });
        }

        let group = find_group(&self.roots, view_id)
            .ok_or_else(|| Status::not_found(format!("no view/group '{view_id}'")))?;
        let slots: Vec<(&str, &str, Column)> = group
            .children
            .iter()
            .filter(|c| !c.panel_id.is_empty())
            .map(|c| (c.panel_id.as_str(), c.label.as_str(), Column::Auto))
            .collect();
        encode_view(view_id, &group.label, ViewLayout::Tabbed, &slots, &bundle)
            .map(|view_descriptor| ViewResponse { view_descriptor })
            .ok_or_else(|| Status::not_found(format!("view '{view_id}' has no resolvable panels")))
    }
}

/// A server stream that yields one item, then stays open until the client
/// disconnects (a static layout has nothing more to push, but the open stream is a
/// valid Watch the shell bridges to SSE — a future dynamic layout source would send
/// more on the same channel). Backed by a 1-slot mpsc: a task sends the item, then
/// parks on `closed()` until the receiver (held by the client) drops.
fn once_then_hold<T: Send + 'static>(
    item: Result<T, Status>,
) -> Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>> {
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        if tx.send(item).await.is_err() {
            return; // client already gone
        }
        tx.closed().await; // park until the client drops the stream
    });
    Box::pin(ReceiverStream::new(rx))
}

// ── panel extraction (a minimal wire-compatible view of the bundle) ──────────
//
// `WireBundle.panels` (`repeated bytes`, tag 2) is byte-identical on the wire to
// the canonical meridian.ui.v1.PanelBundle's `repeated PanelDescriptor panels = 2`
// (both are a series of length-delimited field-2 records), so decoding a real
// compiled bundle here yields each panel's raw serialized PanelDescriptor bytes —
// with none of the ~49-message panel schema mirrored. `WireHeader` reads only
// `panel_id` (tag 1) out of one such record, skipping the rest as unknown fields.

#[derive(Clone, PartialEq, ::prost::Message)]
struct WireBundle {
    #[prost(string, tag = "1")]
    version: String,
    #[prost(bytes = "vec", repeated, tag = "2")]
    panels: Vec<Vec<u8>>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct WireHeader {
    #[prost(string, tag = "1")]
    panel_id: String,
}

/// The raw serialized PanelDescriptor for `panel_id` within a serialized bundle.
fn find_panel_raw(bundle: &WireBundle, panel_id: &str) -> Option<Vec<u8>> {
    bundle
        .panels
        .iter()
        .find(|p| {
            WireHeader::decode(p.as_slice())
                .map(|h| h.panel_id == panel_id)
                .unwrap_or(false)
        })
        .cloned()
}

/// Find the one panel matching `panel_id` and return it as a serialized single-panel
/// PanelBundle (wire-identical to the canonical meridian.ui.v1.PanelBundle, so the
/// browser's `decodeBundle` reads it directly). `None` if the bytes don't decode or
/// no panel matches.
fn extract_panel(bundle_bytes: &[u8], panel_id: &str) -> Option<Vec<u8>> {
    let bundle = WireBundle::decode(bundle_bytes).ok()?;
    let panel = find_panel_raw(&bundle, panel_id)?;
    Some(
        WireBundle {
            version: bundle.version,
            panels: vec![panel],
        }
        .encode_to_vec(),
    )
}

// ── view synthesis (a minimal wire-compatible ViewDescriptor) ────────────────
//
// A ViewDescriptor is the composition tier above panels: a Layout arranging Slots,
// each Slot embedding a PanelDescriptor. We synthesize a TabbedLayout view from a
// nav GROUP: one tab (Slot) per child leaf, its `panel` = the leaf's serialized
// PanelDescriptor lifted verbatim from the bundle. These structs mirror only the
// fields/tags used (meridian-k8s/proto/view.proto): ViewDescriptor{id=1,title=2,
// layout=6,slots=7}, Layout{tabbed=3}, Slot{id=1,title=4,placement=5,panel=6},
// Placement{tab_label=1}. `Slot.panel` is a `bytes` field at tag 6 — byte-identical
// on the wire to `PanelDescriptor panel = 6` — so the embedded descriptor is
// canonical. The output decodes as a real meridian.ui.v1.ViewDescriptor.

#[derive(Clone, PartialEq, ::prost::Message)]
struct WireView {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(string, tag = "2")]
    title: String,
    #[prost(message, optional, tag = "6")]
    layout: Option<WireLayout>,
    #[prost(message, repeated, tag = "7")]
    slots: Vec<WireSlot>,
}

// Layout.mode oneof — a present empty message in exactly one arm.
#[derive(Clone, PartialEq, ::prost::Message)]
struct WireLayout {
    #[prost(message, optional, tag = "2")]
    stacked: Option<WireEmpty>,
    #[prost(message, optional, tag = "3")]
    tabbed: Option<WireEmpty>,
    #[prost(message, optional, tag = "4")]
    two_column: Option<WireEmpty>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct WireEmpty {}

#[derive(Clone, PartialEq, ::prost::Message)]
struct WireSlot {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(string, tag = "4")]
    title: String,
    #[prost(message, optional, tag = "5")]
    placement: Option<WirePlacement>,
    // Slot.panel = PanelDescriptor (tag 6). A bytes field is wire-identical to an
    // embedded message, so this carries the raw serialized PanelDescriptor.
    #[prost(bytes = "vec", tag = "6")]
    panel: Vec<u8>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
struct WirePlacement {
    #[prost(string, tag = "1")]
    tab_label: String,
    // Column (TwoColumnLayout): 1=MAIN, 2=SIDEBAR, 0=unspecified.
    #[prost(int32, tag = "3")]
    column: i32,
}

/// Recursively find a GROUP node (one with children) by id.
fn find_group<'a>(nodes: &'a [NavNode], id: &str) -> Option<&'a NavNode> {
    for n in nodes {
        if n.id == id && !n.children.is_empty() {
            return Some(n);
        }
        if let Some(found) = find_group(&n.children, id) {
            return Some(found);
        }
    }
    None
}

/// Build a serialized ViewDescriptor from `(panel_id, label, column)` slot entries,
/// each panel lifted verbatim from the bundle. `tab_label` is set for a tabbed
/// layout; `column` for two-column. `None` if no slot's panel resolves.
fn encode_view(
    id: &str,
    title: &str,
    layout: ViewLayout,
    slots: &[(&str, &str, Column)],
    bundle: &WireBundle,
) -> Option<Vec<u8>> {
    let tabbed = matches!(layout, ViewLayout::Tabbed);
    let mut wire_slots = Vec::new();
    for (panel_id, label, column) in slots {
        if let Some(panel) = find_panel_raw(bundle, panel_id) {
            wire_slots.push(WireSlot {
                id: (*panel_id).to_string(),
                title: (*label).to_string(),
                placement: Some(WirePlacement {
                    tab_label: if tabbed { (*label).to_string() } else { String::new() },
                    column: column.wire(),
                }),
                panel,
            });
        }
    }
    if wire_slots.is_empty() {
        return None;
    }
    Some(
        WireView {
            id: id.to_string(),
            title: title.to_string(),
            layout: Some(layout.wire()),
            slots: wire_slots,
        }
        .encode_to_vec(),
    )
}

/// Synthesize a tabbed view from a nav group (a tab per child leaf). `view()`
/// inlines this; kept as a free fn for the tests.
#[cfg(test)]
fn synthesize_view(view_id: &str, group: &NavNode, bundle_bytes: &[u8]) -> Option<Vec<u8>> {
    let bundle = WireBundle::decode(bundle_bytes).ok()?;
    let slots: Vec<(&str, &str, Column)> = group
        .children
        .iter()
        .filter(|c| !c.panel_id.is_empty())
        .map(|c| (c.panel_id.as_str(), c.label.as_str(), Column::Auto))
        .collect();
    encode_view(view_id, &group.label, ViewLayout::Tabbed, &slots, &bundle)
}

// ── authored views (public builder API) ──────────────────────────────────────

/// A column in a two-column view (`ViewLayout::TwoColumn`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Auto,
    Main,
    Sidebar,
}

impl Column {
    fn wire(self) -> i32 {
        match self {
            Column::Auto => 0,
            Column::Main => 1,
            Column::Sidebar => 2,
        }
    }
}

/// How an authored view arranges its slots. The shell renders tabbed as a tab
/// strip, stacked as a vertical stack, two-column as main + sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewLayout {
    Tabbed,
    Stacked,
    TwoColumn,
}

impl ViewLayout {
    fn wire(self) -> WireLayout {
        let present = Some(WireEmpty {});
        match self {
            ViewLayout::Stacked => WireLayout { stacked: present, tabbed: None, two_column: None },
            ViewLayout::Tabbed => WireLayout { stacked: None, tabbed: present, two_column: None },
            ViewLayout::TwoColumn => WireLayout { stacked: None, tabbed: None, two_column: present },
        }
    }
}

/// One slot of an authored view: a panel (by id, resolved from the bundle) + its
/// label and, for two-column, its column.
pub struct ViewSlot {
    pub panel_id: String,
    pub label: String,
    pub column: Column,
}

impl ViewSlot {
    /// Place this slot in the main column (two-column layout).
    pub fn main(mut self) -> Self {
        self.column = Column::Main;
        self
    }
    /// Place this slot in the sidebar column (two-column layout).
    pub fn sidebar(mut self) -> Self {
        self.column = Column::Sidebar;
        self
    }
}

/// An authored composed page: a layout arranging slots, each rendering a panel.
pub struct View {
    pub id: String,
    pub title: String,
    pub layout: ViewLayout,
    pub slots: Vec<ViewSlot>,
}

/// Build an authored view (register it with `StaticLayout::with_views` and point a
/// `view_leaf(id, label)` at it).
pub fn view(id: &str, title: &str, layout: ViewLayout, slots: Vec<ViewSlot>) -> View {
    View {
        id: id.to_string(),
        title: title.to_string(),
        layout,
        slots,
    }
}

/// A view slot for `panel_id` (column defaults to Auto; chain `.main()`/`.sidebar()`
/// for a two-column layout).
pub fn slot(panel_id: &str, label: &str) -> ViewSlot {
    ViewSlot {
        panel_id: panel_id.to_string(),
        label: label.to_string(),
        column: Column::Auto,
    }
}

/// A nav leaf that targets a VIEW (a composed page) instead of a single panel — the
/// shell renders it via GetView.
pub fn view_leaf(view_id: &str, label: &str) -> NavNode {
    NavNode {
        id: view_id.to_string(),
        label: label.to_string(),
        view_id: view_id.to_string(),
        ..Default::default()
    }
}

/// A leaf nav node targeting a panel by id (`panel_id` = the PanelDescriptor id).
pub fn leaf(panel_id: &str, label: &str) -> NavNode {
    NavNode {
        id: panel_id.to_string(),
        label: label.to_string(),
        panel_id: panel_id.to_string(),
        ..Default::default()
    }
}

/// A group nav node (a tab group / expandable section) with `children`.
pub fn group(id: &str, label: &str, children: Vec<NavNode>) -> NavNode {
    NavNode {
        id: id.to_string(),
        label: label.to_string(),
        children,
        ..Default::default()
    }
}

/// Serve the LayoutService (only) on `addr`. For an HTTP-facade ("axum-only")
/// plugin that has no gRPC plane of its own: run this alongside the HTTP server,
/// e.g. `tokio::try_join!(web, spec_layout::serve(grpc_addr, nav))?`. A plugin
/// that already runs a tonic Server should instead `.add_service(
/// StaticLayout::new(nav).into_server())` on that server.
pub async fn serve(
    addr: std::net::SocketAddr,
    roots: Vec<NavNode>,
    panels: Option<Arc<Vec<u8>>>,
) -> Result<(), tonic::transport::Error> {
    serve_layout(addr, StaticLayout::new(roots).with_panels(panels)).await
}

/// Serve a pre-built `StaticLayout` (LayoutService only) on `addr`. Use this when a
/// plugin registers authored views: build
/// `StaticLayout::new(roots).with_panels(..).with_views(..)` and pass it here.
pub async fn serve_layout(
    addr: std::net::SocketAddr,
    layout: StaticLayout,
) -> Result<(), tonic::transport::Error> {
    tonic::transport::Server::builder()
        .add_service(layout.into_server())
        .serve(addr)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    // A stand-in "PanelDescriptor": panel_id (tag 1) + a title (tag 2) the header
    // decoder must skip. Field numbers/wire types match the canonical panel, so
    // this exercises the real extraction path (repeated-message == repeated-bytes,
    // unknown-field skipping).
    #[derive(Clone, PartialEq, ::prost::Message)]
    struct FakePanel {
        #[prost(string, tag = "1")]
        panel_id: String,
        #[prost(string, tag = "2")]
        title: String,
    }

    fn bundle(panels: &[(&str, &str)]) -> Vec<u8> {
        WireBundle {
            version: "v1".into(),
            panels: panels
                .iter()
                .map(|(id, title)| {
                    FakePanel {
                        panel_id: (*id).into(),
                        title: (*title).into(),
                    }
                    .encode_to_vec()
                })
                .collect(),
        }
        .encode_to_vec()
    }

    #[test]
    fn extracts_the_matching_panel_as_a_single_panel_bundle() {
        let raw = bundle(&[("repos", "Repos"), ("issues", "Issues")]);
        let out = extract_panel(&raw, "issues").expect("found");
        // The result is a valid PanelBundle with exactly the one panel, intact.
        let decoded = WireBundle::decode(out.as_slice()).unwrap();
        assert_eq!(decoded.version, "v1");
        assert_eq!(decoded.panels.len(), 1);
        let panel = FakePanel::decode(decoded.panels[0].as_slice()).unwrap();
        assert_eq!(panel.panel_id, "issues");
        assert_eq!(panel.title, "Issues"); // the full descriptor survives byte-for-byte
    }

    #[test]
    fn missing_panel_is_none() {
        let raw = bundle(&[("repos", "Repos")]);
        assert!(extract_panel(&raw, "nope").is_none());
    }

    #[test]
    fn garbage_bytes_are_none() {
        assert!(extract_panel(&[0xff, 0xff, 0xff], "x").is_none());
    }

    #[test]
    fn find_group_recurses_and_requires_children() {
        let roots = vec![
            leaf("overview", "Overview"),
            group("cache", "Cache", vec![leaf("cache", "Charts")]),
        ];
        assert!(find_group(&roots, "cache").is_some());
        assert!(find_group(&roots, "overview").is_none()); // a leaf is not a group
        assert!(find_group(&roots, "nope").is_none());
    }

    #[test]
    fn synthesizes_a_tabbed_view_from_a_group() {
        let raw = bundle(&[("cache", "Cache"), ("cache_details", "Cache Details")]);
        let grp = group(
            "cache",
            "Cache",
            vec![leaf("cache", "Charts"), leaf("cache_details", "Details")],
        );
        let out = synthesize_view("cache", &grp, &raw).expect("synthesized");
        let view = WireView::decode(out.as_slice()).unwrap();
        assert_eq!(view.id, "cache");
        assert_eq!(view.title, "Cache");
        assert!(view.layout.unwrap().tabbed.is_some());
        assert_eq!(view.slots.len(), 2);
        assert_eq!(view.slots[0].placement.as_ref().unwrap().tab_label, "Charts");
        // Each slot embeds the canonical PanelDescriptor, intact.
        let p0 = FakePanel::decode(view.slots[0].panel.as_slice()).unwrap();
        assert_eq!(p0.panel_id, "cache");
        assert_eq!(p0.title, "Cache");
    }

    #[test]
    fn synthesize_view_none_when_no_panels_resolve() {
        let raw = bundle(&[("other", "Other")]);
        let grp = group("cache", "Cache", vec![leaf("cache", "Charts")]);
        assert!(synthesize_view("cache", &grp, &raw).is_none());
    }

    #[test]
    fn authored_two_column_view_sets_layout_and_columns() {
        let wb = WireBundle::decode(bundle(&[("overview", "Overview"), ("cache", "Cache")]).as_slice()).unwrap();
        let out = encode_view(
            "dashboard",
            "Dashboard",
            ViewLayout::TwoColumn,
            &[
                ("overview", "Overview", Column::Main),
                ("cache", "Cache", Column::Sidebar),
            ],
            &wb,
        )
        .expect("encoded");
        let view = WireView::decode(out.as_slice()).unwrap();
        let layout = view.layout.unwrap();
        assert!(layout.two_column.is_some());
        assert!(layout.tabbed.is_none());
        assert_eq!(view.slots.len(), 2);
        assert_eq!(view.slots[0].placement.as_ref().unwrap().column, 1); // MAIN
        assert_eq!(view.slots[1].placement.as_ref().unwrap().column, 2); // SIDEBAR
        // Non-tabbed → no tab_label.
        assert_eq!(view.slots[0].placement.as_ref().unwrap().tab_label, "");
    }

    #[tokio::test]
    async fn authored_view_takes_precedence_over_synthesis() {
        let panels = Arc::new(bundle(&[("overview", "Overview"), ("cache", "Cache")]));
        // A nav group "dash" AND an authored view "dash" — the authored one wins.
        let layout = StaticLayout::new(vec![group(
            "dash",
            "Dash",
            vec![leaf("overview", "Overview")],
        )])
        .with_panels(Some(panels))
        .with_views(vec![view(
            "dash",
            "Dashboard",
            ViewLayout::Stacked,
            vec![slot("overview", "Overview"), slot("cache", "Cache")],
        )]);
        let resp = layout.view("dash").expect("resolved");
        let decoded = WireView::decode(resp.view_descriptor.as_slice()).unwrap();
        assert_eq!(decoded.title, "Dashboard"); // authored title, not the group's "Dash"
        assert!(decoded.layout.unwrap().stacked.is_some());
        assert_eq!(decoded.slots.len(), 2); // both authored slots, not the group's one leaf
    }
}
