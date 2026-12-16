use std::fs;
use std::path::Path;

use fcg_core::graph::ImpactDirection;
use fcg_core::{Engine, FindKind};
use tempfile::TempDir;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
}

#[test]
fn tauri_invoke_connects_ts_frontend_to_rust_command() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src-tauri/src/commands.rs",
        r#"
#[tauri::command]
pub async fn get_system_metrics(window_id: String) -> Result<String, String> {
    Ok(window_id)
}
"#,
    );

    write(
        root,
        "src/hooks/useMetrics.ts",
        r#"
import { invoke } from "@tauri-apps/api/core";

export async function loadDashboardMetrics(id: string): Promise<string> {
    return invoke<string>("get_system_metrics", { windowId: id });
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Reverse impact on Rust #[tauri::command] must surface the TS frontend caller.
    let (callers, _) = engine
        .impact("get_system_metrics", ImpactDirection::Callers, 2, false)
        .expect("impact callers");
    assert!(
        callers
            .iter()
            .any(|h| h.symbol == "loadDashboardMetrics" && h.file_path == "src/hooks/useMetrics.ts"),
        "expected TS caller loadDashboardMetrics for Rust tauri::command, got: {callers:?}"
    );

    // Forward impact on TS hook must reach the Rust backend command.
    let (callees, _) = engine
        .impact("loadDashboardMetrics", ImpactDirection::Callees, 2, false)
        .expect("impact callees");
    assert!(
        callees
            .iter()
            .any(|h| h.symbol == "get_system_metrics" && h.file_path == "src-tauri/src/commands.rs"),
        "expected Rust callee get_system_metrics from TS invoke, got: {callees:?}"
    );
}

#[test]
fn http_routes_connect_express_axum_and_fastapi_handlers() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "server/routes.ts",
        r#"
export function listBillingInvoices() {
    return [];
}

export function registerRoutes(app: any) {
    app.get("/api/v1/invoices", listBillingInvoices);
}
"#,
    );

    write(
        root,
        "backend/src/router.rs",
        r#"
use axum::{Router, routing::get};

pub async fn health_status() -> &'static str {
    "ok"
}

pub fn build_router() -> Router {
    Router::new().route("/api/v1/health", get(health_status))
}
"#,
    );

    write(
        root,
        "pyapi/app.py",
        r#"
@app.post("/api/v1/sync")
def trigger_sync():
    return {"ok": True}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. O(log N) exact route lookup via fcg_find
    for (route, expected_file) in [
        ("/api/v1/invoices", "server/routes.ts"),
        ("/api/v1/health", "backend/src/router.rs"),
        ("/api/v1/sync", "pyapi/app.py"),
    ] {
        let hits = engine.find(route, FindKind::All, None).expect("find route");
        assert!(
            hits.iter()
                .any(|h| h.kind == "route" && h.path == expected_file),
            "expected route hit for {route} in {expected_file}, got: {hits:?}"
        );
    }

    // 2. Callers impact on each handler must surface its HTTP route symbol
    let (ts_callers, _) = engine
        .impact("listBillingInvoices", ImpactDirection::Callers, 1, false)
        .expect("ts impact");
    assert!(
        ts_callers.iter().any(|h| h.symbol == "/api/v1/invoices"),
        "expected Express route caller, got: {ts_callers:?}"
    );

    let (rs_callers, _) = engine
        .impact("health_status", ImpactDirection::Callers, 1, false)
        .expect("rs impact");
    assert!(
        rs_callers.iter().any(|h| h.symbol == "/api/v1/health"),
        "expected Axum route caller, got: {rs_callers:?}"
    );

    let (py_callers, _) = engine
        .impact("trigger_sync", ImpactDirection::Callers, 1, false)
        .expect("py impact");
    assert!(
        py_callers.iter().any(|h| h.symbol == "/api/v1/sync"),
        "expected FastAPI route caller, got: {py_callers:?}"
    );
}

#[test]
fn tauri_specta_and_events_connect_across_rust_and_ts() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src-tauri/src/commands.rs",
        r#"
#[tauri::command]
pub async fn get_system_metrics(window_id: String) -> Result<String, String> {
    Ok(window_id)
}

pub fn notify_done(app: AppHandle) {
    let _ = app.emit("sync_done", "ok");
}
"#,
    );

    write(
        root,
        "src/hooks/useMetrics.ts",
        r#"
import { listen } from "@tauri-apps/api/event";

export async function loadViaSpecta() {
    return commands.getSystemMetrics();
}

export function onSyncDone() {
    return 42;
}

export async function subscribeSync() {
    return listen("sync_done", onSyncDone);
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let (callers, _) = engine
        .impact("get_system_metrics", ImpactDirection::Callers, 2, false)
        .expect("specta callers");
    assert!(
        callers
            .iter()
            .any(|h| h.symbol == "loadViaSpecta" && h.file_path == "src/hooks/useMetrics.ts"),
        "expected TS tauri-specta caller loadViaSpecta, got: {callers:?}"
    );

    let (ev_callers, _) = engine
        .impact("onSyncDone", ImpactDirection::Callers, 2, false)
        .expect("event callers");
    assert!(
        ev_callers
            .iter()
            .any(|h| h.symbol == "tauri:event:sync_done"),
        "expected tauri:event:sync_done caller, got: {ev_callers:?}"
    );
    assert!(
        ev_callers
            .iter()
            .any(|h| h.symbol == "notify_done" && h.file_path == "src-tauri/src/commands.rs"),
        "expected Rust emitter notify_done in callers, got: {ev_callers:?}"
    );
}

#[test]
fn nextjs_go_django_and_rails_routes_connect_to_handlers() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src/app/api/orders/route.ts",
        r#"
export function listOrders() {
    return [];
}

export async function GET() {
    return listOrders();
}
"#,
    );

    write(
        root,
        "backend/router.go",
        r#"
package main

func pingHandler() string {
    return "pong"
}

func setupRoutes(r *gin.Engine) {
    r.GET("/api/v1/ping", pingHandler)
}
"#,
    );

    write(
        root,
        "pyapi/views.py",
        r#"
def list_users(request):
    return []
"#,
    );
    write(
        root,
        "pyapi/urls.py",
        r#"
from django.urls import path
from . import views

urlpatterns = [
    path("api/v1/users/", views.list_users, name="list_users"),
]
"#,
    );

    write(
        root,
        "app/controllers/posts_controller.rb",
        r#"
class PostsController
  def index
    []
  end
end
"#,
    );
    write(
        root,
        "config/routes.rb",
        r#"
Rails.application.routes.draw do
  get "/api/v1/posts", to: "posts#index"
end
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    for (route, expected_file) in [
        ("/api/orders", "src/app/api/orders/route.ts"),
        ("/api/v1/ping", "backend/router.go"),
        ("/api/v1/users/", "pyapi/urls.py"),
        ("/api/v1/posts", "config/routes.rb"),
    ] {
        let hits = engine.find(route, FindKind::All, None).expect("find route");
        assert!(
            hits.iter()
                .any(|h| h.kind == "route" && h.path == expected_file),
            "expected route hit for {route} in {expected_file}, got: {hits:?}"
        );
    }

    let (next_callers, _) = engine
        .impact("listOrders", ImpactDirection::Callers, 2, false)
        .expect("next impact");
    assert!(
        next_callers.iter().any(|h| h.symbol == "/api/orders"),
        "expected Next.js route caller for listOrders, got: {next_callers:?}"
    );

    let (go_callers, _) = engine
        .impact("pingHandler", ImpactDirection::Callers, 1, false)
        .expect("go impact");
    assert!(
        go_callers.iter().any(|h| h.symbol == "/api/v1/ping"),
        "expected Go route caller for pingHandler, got: {go_callers:?}"
    );

    let (django_callers, _) = engine
        .impact("list_users", ImpactDirection::Callers, 1, false)
        .expect("django impact");
    assert!(
        django_callers.iter().any(|h| h.symbol == "/api/v1/users/"),
        "expected Django route caller for list_users, got: {django_callers:?}"
    );

    let (rails_callers, _) = engine
        .impact("index", ImpactDirection::Callers, 1, false)
        .expect("rails impact");
    assert!(
        rails_callers.iter().any(|h| h.symbol == "/api/v1/posts"),
        "expected Rails route caller for index, got: {rails_callers:?}"
    );
}

#[test]
fn fcgignore_negation_and_extra_excludes_work_additively() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(root, ".gitignore", "customer/\n");
    write(root, ".fcgignore", "!customer/\nscratch/\n");
    write(
        root,
        ".fcg.toml",
        "[exclude]\nextra_global_exclude = [\"*ignored_mod*\"]\n",
    );

    write(
        root,
        "customer/app.ts",
        "export function customerEntry() { return 1; }\n",
    );
    write(
        root,
        "scratch/tmp.ts",
        "export function scratchFn() { return 2; }\n",
    );
    write(
        root,
        "src/ignored_mod.ts",
        "export function shouldBeExcluded() { return 3; }\n",
    );
    write(
        root,
        "node_modules/pkg/index.js",
        "export function defaultExcluded() { return 4; }\n",
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let customer_hits = engine
        .find("customerEntry", FindKind::All, None)
        .expect("find customerEntry");
    assert!(
        customer_hits.iter().any(|h| h.path == "customer/app.ts"),
        "expected !customer/ in .fcgignore to override .gitignore, got: {customer_hits:?}"
    );

    let scratch_hits = engine
        .find("scratchFn", FindKind::All, None)
        .expect("find scratchFn");
    assert!(
        scratch_hits.is_empty(),
        "expected scratch/ in .fcgignore to be excluded, got: {scratch_hits:?}"
    );

    let extra_hits = engine
        .find("shouldBeExcluded", FindKind::All, None)
        .expect("find shouldBeExcluded");
    assert!(
        extra_hits.is_empty(),
        "expected extra_global_exclude to exclude src/ignored_mod.ts, got: {extra_hits:?}"
    );

    let default_hits = engine
        .find("defaultExcluded", FindKind::All, None)
        .expect("find defaultExcluded");
    assert!(
        default_hits.is_empty(),
        "expected default node_modules exclude to remain active, got: {default_hits:?}"
    );
}

#[test]
fn graphql_grpc_trpc_nestjs_spring_and_laravel_bridges_connect() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // 1. GraphQL schema + TS resolver
    write(
        root,
        "schema/api.graphql",
        r#"
type Query {
  currentUser(id: ID!): User
}
"#,
    );
    write(
        root,
        "server/resolvers.ts",
        r#"
export function loadCurrentUser() {
    return { id: "1" };
}

export const resolvers = {
    Query: {
        currentUser: loadCurrentUser,
    },
};
"#,
    );

    // 2. gRPC / Protobuf service
    write(
        root,
        "proto/billing.proto",
        r#"
syntax = "proto3";
service BillingService {
  rpc ChargeCard (ChargeReq) returns (ChargeResp);
}
"#,
    );

    // 3. tRPC router + React client
    write(
        root,
        "server/trpc.ts",
        r#"
export function fetchInvoiceById() {
    return { total: 100 };
}

export const appRouter = {
    getInvoice: publicProcedure.query(fetchInvoiceById),
};
"#,
    );
    write(
        root,
        "web/BillingCard.ts",
        r#"
export function BillingCard() {
    return trpc.billing.getInvoice.useQuery();
}
"#,
    );

    // 4. NestJS controller
    write(
        root,
        "nest/users.controller.ts",
        r#"
@Controller("api/v2/users")
export class UsersController {
    @Get(":id")
    findOneUser() {
        return {};
    }
}
"#,
    );

    // 5. Spring Boot controller
    write(
        root,
        "spring/OrderController.java",
        r#"
@RestController
@RequestMapping("/api/v2/orders")
public class OrderController {
    @GetMapping("/{id}")
    public String getOrderById() {
        return "ok";
    }
}
"#,
    );

    // 6. Laravel routes + controller
    write(
        root,
        "laravel/PostController.php",
        r#"<?php
class PostController {
    public function showPost() {
        return [];
    }
}
"#,
    );
    write(
        root,
        "laravel/routes.php",
        r#"<?php
Route::get('/api/v2/posts', [PostController::class, 'showPost']);
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Verify O(log N) route lookup for all 6 ecosystems
    for (route, expected_file) in [
        ("gql:Query.currentUser", "schema/api.graphql"),
        ("grpc:BillingService.ChargeCard", "proto/billing.proto"),
        ("trpc:getInvoice", "server/trpc.ts"),
        ("/api/v2/users/:id", "nest/users.controller.ts"),
        ("/api/v2/orders/{id}", "spring/OrderController.java"),
        ("/api/v2/posts", "laravel/routes.php"),
    ] {
        let hits = engine.find(route, FindKind::All, None).expect("find route");
        assert!(
            hits.iter()
                .any(|h| h.kind == "route" && h.path == expected_file),
            "expected route hit for {route} in {expected_file}, got: {hits:?}"
        );
    }

    // GraphQL resolver impact
    let (gql_callers, _) = engine
        .impact("loadCurrentUser", ImpactDirection::Callers, 1, false)
        .expect("gql impact");
    assert!(
        gql_callers
            .iter()
            .any(|h| h.symbol == "gql:Query.currentUser"),
        "expected gql:Query.currentUser caller, got: {gql_callers:?}"
    );

    // tRPC end-to-end client -> procedure -> handler impact
    let (trpc_callers, _) = engine
        .impact("fetchInvoiceById", ImpactDirection::Callers, 2, false)
        .expect("trpc impact");
    assert!(
        trpc_callers.iter().any(|h| h.symbol == "trpc:getInvoice"),
        "expected trpc:getInvoice caller, got: {trpc_callers:?}"
    );
    assert!(
        trpc_callers
            .iter()
            .any(|h| h.symbol == "BillingCard" && h.file_path == "web/BillingCard.ts"),
        "expected tRPC client BillingCard caller, got: {trpc_callers:?}"
    );

    // NestJS controller impact
    let (nest_callers, _) = engine
        .impact("findOneUser", ImpactDirection::Callers, 1, false)
        .expect("nest impact");
    assert!(
        nest_callers.iter().any(|h| h.symbol == "/api/v2/users/:id"),
        "expected NestJS route caller, got: {nest_callers:?}"
    );

    // Spring Boot controller impact
    let (spring_callers, _) = engine
        .impact("getOrderById", ImpactDirection::Callers, 1, false)
        .expect("spring impact");
    assert!(
        spring_callers
            .iter()
            .any(|h| h.symbol == "/api/v2/orders/{id}"),
        "expected Spring Boot route caller, got: {spring_callers:?}"
    );

    // Laravel route impact
    let (laravel_callers, _) = engine
        .impact("showPost", ImpactDirection::Callers, 1, false)
        .expect("laravel impact");
    assert!(
        laravel_callers.iter().any(|h| h.symbol == "/api/v2/posts"),
        "expected Laravel route caller, got: {laravel_callers:?}"
    );
}

#[test]
fn nifra_typed_client_capabilities_and_live_refresh_connect() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "server/app.ts",
        r#"
export function findUserRecord(id: string) {
    return { id };
}

export function registerNifraRoutes(app: any) {
    app.get("/users/:id", (c: any) => findUserRecord(c.params.id));
}

export function addItemOnTheServer(sku: string) {
    publish("cart:42");
    return sku;
}

export const addToCartCap = defineAgentCapability({
    name: "cart.add",
    execute: addItemOnTheServer,
});
"#,
    );

    write(
        root,
        "client/profile.ts",
        r#"
export async function loadUserProfile(id: string) {
    return api.users({ id }).get();
}

export function loadCartSidebar() {
    live("cart:42");
    return [];
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. Nifra typed client `api.users({ id }).get()` -> `/users/:id` -> inline handler -> `findUserRecord`
    let (route_callers, _) = engine
        .impact("findUserRecord", ImpactDirection::Callers, 2, false)
        .expect("nifra route impact");
    assert!(
        route_callers.iter().any(|h| h.symbol == "/users/:id"),
        "expected Nifra server route /users/:id caller, got: {route_callers:?}"
    );
    assert!(
        route_callers
            .iter()
            .any(|h| h.symbol == "loadUserProfile" && h.file_path == "client/profile.ts"),
        "expected Nifra typed client loadUserProfile caller, got: {route_callers:?}"
    );

    // 2. Nifra `defineAgentCapability({ name: "cart.add", execute: addItemOnTheServer })`
    let (cap_callers, _) = engine
        .impact("addItemOnTheServer", ImpactDirection::Callers, 1, false)
        .expect("nifra capability impact");
    assert!(
        cap_callers.iter().any(|h| h.symbol == "nifra:cap:cart.add"),
        "expected nifra:cap:cart.add caller, got: {cap_callers:?}"
    );

    // 3. Nifra live refresh `publish("cart:42")` -> `nifra:live:cart:42` -> `loadCartSidebar`
    let (live_callers, _) = engine
        .impact("loadCartSidebar", ImpactDirection::Callers, 2, false)
        .expect("nifra live impact");
    assert!(
        live_callers
            .iter()
            .any(|h| h.symbol == "nifra:live:cart:42"),
        "expected nifra:live:cart:42 caller, got: {live_callers:?}"
    );
    assert!(
        live_callers
            .iter()
            .any(|h| h.symbol == "addItemOnTheServer" && h.file_path == "server/app.ts"),
        "expected publisher addItemOnTheServer in live callers, got: {live_callers:?}"
    );
}

#[test]
fn static_receiver_type_and_polymorphic_dispatch_avoid_collisions() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src/services.ts",
        r#"
export interface Runner {
    execute(): void;
}

export class BillingRunner implements Runner {
    execute() {
        return "billing";
    }
}

export class UnrelatedService {
    execute() {
        return "unrelated";
    }
}

export function runBillingJob() {
    const svc = new BillingRunner();
    svc.execute();
}

export function runPolymorphic(runner: Runner) {
    runner.execute();
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. Concrete receiver type (`const svc = new BillingRunner(); svc.execute()`)
    //    and interface dispatch (`runner: Runner; runner.execute()`) must both resolve to BillingRunner.execute
    //    without pulling in UnrelatedService.execute.
    let (callees, _) = engine
        .impact("runBillingJob", ImpactDirection::Callees, 1, false)
        .expect("billing callees");
    assert!(
        callees.iter().any(|h| h.symbol == "execute"),
        "expected BillingRunner.execute in runBillingJob callees, got: {callees:?}"
    );
    assert_eq!(
        callees.iter().filter(|h| h.symbol == "execute").count(),
        1,
        "expected exactly 1 execute target (BillingRunner, not UnrelatedService), got: {callees:?}"
    );

    let (poly_callees, _) = engine
        .impact("runPolymorphic", ImpactDirection::Callees, 1, false)
        .expect("poly callees");
    assert_eq!(
        poly_callees.iter().filter(|h| h.symbol == "execute").count(),
        1,
        "expected polymorphic Runner.execute to resolve to BillingRunner.execute only, got: {poly_callees:?}"
    );

    // 2. Visual graph export (`fcg ui`) produces non-empty ego-graph
    let export = engine
        .export_graph(Some("runBillingJob"), 2, 100)
        .expect("export_graph");
    assert!(
        export
            .nodes
            .iter()
            .any(|n| n.name == "runBillingJob" && n.is_seed),
        "expected seed node runBillingJob in export_graph"
    );
    assert!(
        !export.edges.is_empty(),
        "expected edges in export_graph output"
    );
}

#[test]
fn grpc_stubs_connect_proto_rust_go_and_ts_end_to_end() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // 1. Protobuf service definition
    write(
        root,
        "proto/billing.proto",
        r#"
syntax = "proto3";
service BillingService {
  rpc ChargeCard (ChargeReq) returns (ChargeResp);
}
"#,
    );

    // 2. Rust Tonic server + Rust Tonic client
    write(
        root,
        "rust_svc/server.rs",
        r#"
pub struct MyBillingServer;

impl BillingService for MyBillingServer {
    pub async fn charge_card(&self) {
        let _ = 1;
    }
}

pub async fn rust_checkout(addr: String) {
    let mut client = BillingServiceClient::connect(addr).await.unwrap();
    client.charge_card();
}
"#,
    );

    // 3. Go grpc-go server + Go grpc-go client
    write(
        root,
        "go_svc/billing.go",
        r#"
package billing

type goBillingServer struct {
    pb.UnimplementedBillingServiceServer
}

func (s *goBillingServer) ChargeCard() {
}

func GoCheckout(conn any) {
    client := pb.NewBillingServiceClient(conn)
    client.ChargeCard()
}
"#,
    );

    // 4. TS @grpc/grpc-js client + server.addService
    write(
        root,
        "ts_svc/client.ts",
        r#"
export function tsCheckout() {
    const client = new BillingServiceClient("localhost:50051");
    client.chargeCard({});
}

export function handleTsCharge() {
    return true;
}

export function registerTsGrpc(server: any) {
    server.addService(BillingServiceService, { chargeCard: handleTsCharge });
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Impact on Rust server handler `charge_card` must reach Rust, Go, and TS gRPC clients via `grpc:BillingService.ChargeCard`!
    let (rust_callers, _) = engine
        .impact("charge_card", ImpactDirection::Callers, 2, false)
        .expect("rust grpc callers");
    assert!(
        rust_callers
            .iter()
            .any(|h| h.symbol == "grpc:BillingService.ChargeCard"),
        "expected grpc:BillingService.ChargeCard route caller for Rust Tonic handler, got: {rust_callers:?}"
    );
    assert!(
        rust_callers.iter().any(|h| h.symbol == "rust_checkout"),
        "expected Rust Tonic client rust_checkout in callers, got: {rust_callers:?}"
    );
    assert!(
        rust_callers.iter().any(|h| h.symbol == "GoCheckout"),
        "expected Go gRPC client GoCheckout in callers, got: {rust_callers:?}"
    );
    assert!(
        rust_callers.iter().any(|h| h.symbol == "tsCheckout"),
        "expected TS gRPC client tsCheckout in callers, got: {rust_callers:?}"
    );

    // Impact on Go server handler `ChargeCard` must also reach TS/Rust/Go gRPC clients
    let (go_callers, _) = engine
        .impact("ChargeCard", ImpactDirection::Callers, 2, false)
        .expect("go grpc callers");
    assert!(
        go_callers.iter().any(|h| h.symbol == "tsCheckout"),
        "expected TS gRPC client tsCheckout for Go gRPC server, got: {go_callers:?}"
    );

    // Impact on TS `addService` handler `handleTsCharge` must reach callers
    let (ts_callers, _) = engine
        .impact("handleTsCharge", ImpactDirection::Callers, 2, false)
        .expect("ts grpc callers");
    assert!(
        ts_callers.iter().any(|h| h.symbol == "GoCheckout"),
        "expected Go gRPC client GoCheckout for TS gRPC server, got: {ts_callers:?}"
    );
}

#[test]
fn framework_di_graphs_connect_nestjs_and_spring_boot() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // 1. NestJS / Angular constructor DI (`@Injectable` + `private readonly ledger: LedgerService`)
    write(
        root,
        "nest/ledger.service.ts",
        r#"
@Injectable()
export class LedgerService {
    recordPayment() {
        return true;
    }
}

export class AuditLogger {
    recordPayment() {
        return false;
    }
}

@Controller("orders")
export class NestOrderController {
    constructor(private readonly ledger: LedgerService) {}

    @Post()
    createOrder() {
        return this.ledger.recordPayment();
    }
}
"#,
    );

    // 2. Spring Boot `@Autowired` field DI
    write(
        root,
        "spring/Billing.java",
        r#"
public class SpringLedgerService {
    public String recordSpringPayment() {
        return "ok";
    }
}

public class UnrelatedSpringLogger {
    public String recordSpringPayment() {
        return "nope";
    }
}

@RestController
public class SpringOrderController {
    @Autowired
    private SpringLedgerService ledgerService;

    public String submitOrder() {
        return ledgerService.recordSpringPayment();
    }
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // NestJS DI: `LedgerService` callers include `NestOrderController`
    let (nest_di_callers, _) = engine
        .impact("LedgerService", ImpactDirection::Callers, 1, false)
        .expect("nest di callers");
    assert!(
        nest_di_callers
            .iter()
            .any(|h| h.symbol == "NestOrderController"),
        "expected NestOrderController DI dependency on LedgerService, got: {nest_di_callers:?}"
    );

    // NestJS `this.ledger.recordPayment()` resolves strictly to LedgerService.recordPayment (1 target, not AuditLogger)
    let (nest_callees, _) = engine
        .impact("createOrder", ImpactDirection::Callees, 1, false)
        .expect("nest callees");
    assert_eq!(
        nest_callees
            .iter()
            .filter(|h| h.symbol == "recordPayment")
            .count(),
        1,
        "expected this.ledger.recordPayment() to resolve strictly to LedgerService.recordPayment, got: {nest_callees:?}"
    );

    // Spring Boot DI: `SpringLedgerService` callers include `SpringOrderController`
    let (spring_di_callers, _) = engine
        .impact("SpringLedgerService", ImpactDirection::Callers, 1, false)
        .expect("spring di callers");
    assert!(
        spring_di_callers
            .iter()
            .any(|h| h.symbol == "SpringOrderController"),
        "expected SpringOrderController @Autowired DI edge to SpringLedgerService, got: {spring_di_callers:?}"
    );

    // Spring Boot `ledgerService.recordSpringPayment()` resolves strictly to SpringLedgerService.recordSpringPayment
    let (spring_callees, _) = engine
        .impact("submitOrder", ImpactDirection::Callees, 1, false)
        .expect("spring callees");
    assert_eq!(
        spring_callees
            .iter()
            .filter(|h| h.symbol == "recordSpringPayment")
            .count(),
        1,
        "expected ledgerService.recordSpringPayment() to resolve strictly to SpringLedgerService.recordSpringPayment, got: {spring_callees:?}"
    );
}

#[test]
fn frontend_navigation_routes_connect_links_routers_and_pages() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // 1. Next.js App Router pages (with route group + dynamic segment)
    write(
        root,
        "src/app/(dashboard)/settings/page.tsx",
        r#"
export default function SettingsPage() {
    return <div>Settings</div>;
}
"#,
    );
    write(
        root,
        "src/app/users/[id]/page.tsx",
        r#"
export default function UserProfilePage() {
    return <div>Profile</div>;
}
"#,
    );

    // 2. React Router declarative <Route> + object config + JSX/imperative navigators
    write(
        root,
        "src/pages/BillingPage.tsx",
        r#"
export function BillingPage() {
    return <div>Billing</div>;
}
"#,
    );
    write(
        root,
        "src/pages/ReportsView.tsx",
        r#"
export function ReportsView() {
    return <div>Reports</div>;
}
"#,
    );
    write(
        root,
        "src/AppRouter.tsx",
        r#"
import { BillingPage } from "./pages/BillingPage";
import { ReportsView } from "./pages/ReportsView";

export const routes = [
    { path: "/reports", component: ReportsView },
];

export function AppRouter() {
    return <Route path="/billing" element={<BillingPage />} />;
}
"#,
    );

    write(
        root,
        "src/components/Navbar.tsx",
        r#"
export function Navbar({ router, userId }: any) {
    function openUser() {
        router.push(`/users/${userId}`);
    }
    function goReports() {
        navigate("/reports");
    }
    return (
        <nav>
            <Link href="/settings">Settings</Link>
            <NavLink to="/billing">Billing</NavLink>
            <button onClick={openUser}>User</button>
            <button onClick={goReports}>Reports</button>
        </nav>
    );
}
"#,
    );

    // 3. SvelteKit page + template link
    write(
        root,
        "src/routes/pricing/+page.svelte",
        r#"<script lang="ts">
export function loadPricing() {
    return 99;
}
</script>
<h1>Pricing</h1>
"#,
    );
    write(
        root,
        "src/components/Footer.svelte",
        r#"<footer><a href="/pricing">Pricing</a></footer>"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Next.js App Router `<Link href="/settings">` -> `nav:/settings` -> `SettingsPage`
    let (settings_callers, _) = engine
        .impact("SettingsPage", ImpactDirection::Callers, 2, false)
        .expect("settings callers");
    assert!(
        settings_callers.iter().any(|h| h.symbol == "nav:/settings"),
        "expected nav:/settings route caller for SettingsPage, got: {settings_callers:?}"
    );
    assert!(
        settings_callers
            .iter()
            .any(|h| h.symbol == "Navbar" && h.file_path == "src/components/Navbar.tsx"),
        "expected Navbar caller for SettingsPage via <Link href=\"/settings\">, got: {settings_callers:?}"
    );

    // Dynamic template literal `router.push(\`/users/${userId}\`)` -> `nav:/users/:*` -> `UserProfilePage`
    let (user_callers, _) = engine
        .impact("UserProfilePage", ImpactDirection::Callers, 2, false)
        .expect("user profile callers");
    assert!(
        user_callers.iter().any(|h| h.symbol == "nav:/users/:*"),
        "expected nav:/users/:* route caller for UserProfilePage, got: {user_callers:?}"
    );
    assert!(
        user_callers.iter().any(|h| h.symbol == "openUser"),
        "expected openUser caller for UserProfilePage via router.push template literal, got: {user_callers:?}"
    );

    // React Router `<Route path="/billing" element={<BillingPage />} />` <- `<NavLink to="/billing">`
    let (route_callers, _) = engine
        .impact("BillingPage", ImpactDirection::Callers, 2, false)
        .expect("billing callers");
    assert!(
        route_callers.iter().any(|h| h.symbol == "Navbar"),
        "expected Navbar caller for BillingPage via <NavLink to=\"/billing\">, got: {route_callers:?}"
    );

    // Route config object `{ path: "/reports", component: ReportsView }` <- `navigate("/reports")`
    let (reports_callers, _) = engine
        .impact("ReportsView", ImpactDirection::Callers, 2, false)
        .expect("reports callers");
    assert!(
        reports_callers.iter().any(|h| h.symbol == "goReports"),
        "expected goReports caller for ReportsView via navigate(\"/reports\"), got: {reports_callers:?}"
    );

    // SvelteKit `src/routes/pricing/+page.svelte` <- `<a href="/pricing">` in `Footer.svelte`
    let (pricing_callers, _) = engine
        .impact("nav:/pricing", ImpactDirection::Callers, 1, false)
        .expect("pricing callers");
    assert!(
        pricing_callers
            .iter()
            .any(|h| h.file_path == "src/components/Footer.svelte"),
        "expected Footer.svelte caller for nav:/pricing, got: {pricing_callers:?}"
    );
}

#[test]
fn nested_config_keys_in_json_toml_and_yaml_are_explorable() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "Cargo.toml",
        r#"[workspace.package]
edition = "2021"
rust-version = "1.90"
"#,
    );

    write(
        root,
        "editors/vscode/package.json",
        r#"{
  "name": "fast-code-graph",
  "contributes": {
    "mcpServerDefinitionProviders": [
      {
        "id": "fcg.mcpServerProvider",
        "label": "Fast Code Graph (fcg)"
      }
    ]
  }
}
"#,
    );

    write(
        root,
        "config/app.yaml",
        r#"server:
  auth:
    session_timeout: 3600
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let cargo_res = engine
        .explore(
            "What minimum Rust version (`rust-version`) is configured for the workspace?",
            None,
            4,
            1,
            false,
        )
        .expect("explore cargo");
    let cargo_out = engine.format_explore(&cargo_res, 1000);
    assert!(
        cargo_out.contains("Cargo.toml") && cargo_out.contains("1.90"),
        "expected Cargo.toml + 1.90 in explore output, got:\n{cargo_out}"
    );

    let vscode_res = engine
        .explore(
            "What MCP server provider ID is registered in the VS Code extension manifest?",
            None,
            4,
            1,
            false,
        )
        .expect("explore vscode");
    let vscode_out = engine.format_explore(&vscode_res, 1000);
    assert!(
        vscode_out.contains("editors/vscode/package.json")
            && vscode_out.contains("fcg.mcpServerProvider"),
        "expected editors/vscode/package.json + fcg.mcpServerProvider in explore output, got:\n{vscode_out}"
    );

    let yaml_res = engine
        .explore("Where is session_timeout configured?", None, 4, 1, false)
        .expect("explore yaml");
    let yaml_out = engine.format_explore(&yaml_res, 1000);
    assert!(
        yaml_out.contains("config/app.yaml") && yaml_out.contains("3600"),
        "expected config/app.yaml + 3600 in explore output, got:\n{yaml_out}"
    );
}

#[test]
fn trace_finds_shortest_and_alternative_cross_bridge_paths() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "web/LoginButton.tsx",
        r#"
export function LoginButton() {
    handleSubmit();
    fallbackSubmit();
}

export function handleSubmit() {
    return fetch("/api/auth/sign-in", { method: "POST" });
}

export function fallbackSubmit() {
    return retrySignIn();
}

export function retrySignIn() {
    return fetch("/api/auth/sign-in", { method: "POST" });
}
"#,
    );

    write(
        root,
        "server/auth.ts",
        r#"
export function createSession(userId: string) {
    return { token: userId };
}

export function signInHandler() {
    return createSession("u1");
}

export function registerAuthRoutes(app: any) {
    app.post("/api/auth/sign-in", signInHandler);
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let trace = engine
        .trace("LoginButton", "createSession", 8, 3, false)
        .expect("trace");
    assert!(
        trace.paths.len() >= 2,
        "expected shortest + alternative cross-bridge paths, got: {trace:?}"
    );
    let shortest_syms: Vec<&str> = trace.paths[0]
        .steps
        .iter()
        .map(|s| s.symbol.as_str())
        .collect();
    assert_eq!(
        shortest_syms,
        vec![
            "LoginButton",
            "handleSubmit",
            "/api/auth/sign-in",
            "signInHandler",
            "createSession"
        ],
        "expected shortest cross-bridge path through /api/auth/sign-in, got: {shortest_syms:?}"
    );
    assert!(
        trace.paths[1]
            .steps
            .iter()
            .any(|s| s.symbol == "fallbackSubmit"),
        "expected alternative path via fallbackSubmit, got: {:?}",
        trace.paths[1]
    );

    let formatted = engine.format_trace(&trace, 800);
    assert!(
        formatted.contains("# path 1")
            && formatted.contains("/api/auth/sign-in")
            && formatted.contains("createSession"),
        "expected formatted trace output, got:\n{formatted}"
    );
}

#[test]
fn affected_tests_finds_direct_and_deep_transitive_tests() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src/core.ts",
        "export function coreFn() { return 1; }\n",
    );
    write(
        root,
        "src/svc1.ts",
        "import { coreFn } from \"./core\";\nexport function s1() { return coreFn(); }\n",
    );
    write(
        root,
        "src/svc2.ts",
        "import { s1 } from \"./svc1\";\nexport function s2() { return s1(); }\n",
    );
    write(
        root,
        "src/svc3.ts",
        "import { s2 } from \"./svc2\";\nexport function s3() { return s2(); }\n",
    );
    write(
        root,
        "src/svc4.ts",
        "import { s3 } from \"./svc3\";\nexport function s4() { return s3(); }\n",
    );
    write(
        root,
        "src/svc5.ts",
        "import { s4 } from \"./svc4\";\nexport function s5() { return s4(); }\n",
    );
    write(
        root,
        "src/core.test.ts",
        "import { coreFn } from \"./core\";\nexport function testCore() { return coreFn(); }\n",
    );
    write(
        root,
        "tests/deep.test.ts",
        "import { s5 } from \"../src/svc5\";\nexport function testDeep() { return s5(); }\n",
    );
    write(
        root,
        "tests/unrelated.test.ts",
        "export function testUnrelated() { return 0; }\n",
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let affected = engine
        .affected(&["src/core.ts".to_owned()], 12)
        .expect("affected");
    assert!(
        affected
            .direct
            .iter()
            .any(|t| t.file_path == "src/core.test.ts" && t.hop == 1),
        "expected src/core.test.ts as direct hop-1 test, got: {affected:?}"
    );
    assert!(
        affected
            .transitive
            .iter()
            .any(|t| t.file_path == "tests/deep.test.ts" && t.hop >= 5),
        "expected tests/deep.test.ts as deep transitive test (>4 hops), got: {affected:?}"
    );
    assert!(
        !affected
            .direct
            .iter()
            .chain(affected.transitive.iter())
            .any(|t| t.file_path == "tests/unrelated.test.ts"),
        "did not expect unrelated.test.ts in affected tests, got: {affected:?}"
    );

    let formatted = engine.format_affected(&affected, 1000);
    assert!(
        formatted.contains("# direct")
            && formatted.contains("src/core.test.ts")
            && formatted.contains("# transitive")
            && formatted.contains("tests/deep.test.ts"),
        "expected grouped direct/transitive output, got:\n{formatted}"
    );
}

#[test]
fn js_event_emitters_middleware_chains_and_tauri_wrappers_connect() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // 1. JS/TS EventEmitter & CustomEvent pub/sub
    write(
        root,
        "src/events/billing.ts",
        r#"
export function notifyBilling(orderId: string) {
    return orderId;
}

export function refreshCart() {
    return true;
}

export function registerEventListeners(bus: any, target: any) {
    bus.on("order:paid", notifyBilling);
    target.addEventListener("cart:updated", refreshCart);
}
"#,
    );
    write(
        root,
        "src/events/checkout.ts",
        r#"
export function completeCheckout(bus: any, target: any) {
    bus.emit("order:paid", "ord_1");
    target.dispatchEvent(new CustomEvent("cart:updated"));
}
"#,
    );

    // 2. Express middleware chains (`app.use` global + prefix) & Next.js `middleware.ts`
    write(
        root,
        "server/admin.ts",
        r#"
export function requestLogger(req: any, res: any, next: any) {
    return next();
}

export function requireAdmin(req: any, res: any, next: any) {
    return next();
}

export function validateBody(req: any, res: any, next: any) {
    return next();
}

export function createAdminUser(req: any, res: any) {
    return res.json({ ok: true });
}

export function mountAdminApp(app: any) {
    app.use(requestLogger);
    app.use("/api/admin", requireAdmin);
    app.post("/api/admin/users", validateBody, createAdminUser);
}
"#,
    );
    write(
        root,
        "src/middleware.ts",
        r#"
export function middleware(req: any) {
    return req;
}

export const config = {
    matcher: ["/dashboard/:path*"],
};
"#,
    );
    write(
        root,
        "src/app/dashboard/page.tsx",
        r#"
export default function DashboardPage() {
    return <div>Dashboard</div>;
}
"#,
    );

    // 3. Custom Tauri invoke() wrappers (local arbitrary-name + cross-file *invoke* wrapper)
    write(
        root,
        "src-tauri/src/metrics.rs",
        r#"
#[tauri::command]
pub async fn get_gpu_metrics() -> Result<String, String> {
    Ok("ok".into())
}
"#,
    );
    write(
        root,
        "src/ipc/localWrapper.ts",
        r#"
import { invoke } from "@tauri-apps/api/core";

export function runBackend(cmd: string, args?: any) {
    return invoke(cmd, args);
}

export async function fetchGpuLocal() {
    return runBackend("get_gpu_metrics");
}
"#,
    );
    write(
        root,
        "src/ipc/crossFileCaller.ts",
        r#"
import { safeInvoke } from "./bridge";

export async function fetchGpuCrossFile() {
    return safeInvoke("get_gpu_metrics");
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1a. EventEmitter `bus.emit("order:paid")` -> `event:order:paid` -> `notifyBilling`
    let (notify_callers, _) = engine
        .impact("notifyBilling", ImpactDirection::Callers, 2, false)
        .expect("event emitter callers");
    assert!(
        notify_callers
            .iter()
            .any(|h| h.symbol == "event:order:paid"),
        "expected event:order:paid route caller for notifyBilling, got: {notify_callers:?}"
    );
    assert!(
        notify_callers
            .iter()
            .any(|h| h.symbol == "completeCheckout"),
        "expected completeCheckout emitter in notifyBilling callers, got: {notify_callers:?}"
    );

    // 1b. CustomEvent `dispatchEvent(new CustomEvent("cart:updated"))` -> `event:cart:updated` -> `refreshCart`
    let (cart_callers, _) = engine
        .impact("refreshCart", ImpactDirection::Callers, 2, false)
        .expect("custom event callers");
    assert!(
        cart_callers.iter().any(|h| h.symbol == "completeCheckout"),
        "expected completeCheckout CustomEvent emitter in refreshCart callers, got: {cart_callers:?}"
    );

    // 1c. `fcg trace` traverses event bridge end-to-end
    let ev_trace = engine
        .trace("completeCheckout", "notifyBilling", 6, 1, false)
        .expect("event trace");
    assert!(
        !ev_trace.paths.is_empty()
            && ev_trace.paths[0]
                .steps
                .iter()
                .any(|s| s.symbol == "event:order:paid"),
        "expected trace through event:order:paid, got: {ev_trace:?}"
    );

    // 2a. Express middleware chain: `/api/admin/users` connects to requestLogger, requireAdmin, validateBody, and createAdminUser
    let (route_callees, _) = engine
        .impact("/api/admin/users", ImpactDirection::Callees, 1, false)
        .expect("express route callees");
    for expected in [
        "requestLogger",
        "requireAdmin",
        "validateBody",
        "createAdminUser",
    ] {
        assert!(
            route_callees.iter().any(|h| h.symbol == expected),
            "expected Express middleware/handler {expected} on /api/admin/users, got: {route_callees:?}"
        );
    }

    // 2b. Next.js `middleware.ts` `config.matcher: ["/dashboard/:path*"]` connects to `nav:/dashboard`
    let (mw_callees, _) = engine
        .impact("nav:/dashboard", ImpactDirection::Callees, 1, false)
        .expect("nextjs middleware callees");
    assert!(
        mw_callees.iter().any(|h| h.symbol == "middleware"),
        "expected Next.js middleware attached to nav:/dashboard, got: {mw_callees:?}"
    );

    // 3. Custom Tauri invoke() wrappers (both local arbitrary-name and cross-file *invoke*)
    let (gpu_callers, _) = engine
        .impact("get_gpu_metrics", ImpactDirection::Callers, 2, false)
        .expect("tauri wrapper callers");
    assert!(
        gpu_callers
            .iter()
            .any(|h| h.symbol == "fetchGpuLocal" && h.file_path == "src/ipc/localWrapper.ts"),
        "expected local Tauri wrapper caller fetchGpuLocal, got: {gpu_callers:?}"
    );
    assert!(
        gpu_callers
            .iter()
            .any(|h| h.symbol == "fetchGpuCrossFile" && h.file_path == "src/ipc/crossFileCaller.ts"),
        "expected cross-file Tauri wrapper caller fetchGpuCrossFile, got: {gpu_callers:?}"
    );
}

#[test]
fn invalid_git_ref_returns_explicit_error_in_affected_and_impact() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // Initialize a real git repo with one commit so git runs and rejects a bogus ref.
    let status = std::process::Command::new("git")
        .current_dir(root)
        .args(["init", "-q"])
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed");

    write(
        root,
        "src/app.ts",
        "export function runApp() { return 1; }\n",
    );
    let _ = std::process::Command::new("git")
        .current_dir(root)
        .args(["add", "."])
        .status();
    let _ = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=fcg-test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ])
        .status();

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let err_affected = engine
        .affected(&["git:nonexistent_ref_xyz".to_owned()], 8)
        .expect_err("invalid git ref must error in affected()");
    assert!(
        matches!(err_affected, fcg_core::FcgError::InvalidInput(_)),
        "expected InvalidInput, got: {err_affected:?}"
    );

    let err_impact = engine
        .impact(
            "git:nonexistent_ref_xyz",
            ImpactDirection::Callers,
            2,
            false,
        )
        .expect_err("invalid git ref must error in impact()");
    assert!(
        matches!(err_impact, fcg_core::FcgError::InvalidInput(_)),
        "expected InvalidInput, got: {err_impact:?}"
    );
}

#[test]
fn affected_reports_incomplete_result_when_input_limits_exceeded() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(root, "src/a.ts", "export function a() { return 1; }\n");
    write(
        root,
        "src/a.test.ts",
        "import { a } from \"./a\";\nexport function testA() { return a(); }\n",
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // > 4,096 targets must mark truncated + input_truncated + reason
    let mut many_targets: Vec<String> = (0..4_100).map(|i| format!("src/missing_{i}.ts")).collect();
    many_targets[0] = "src/a.ts".to_owned();
    let res = engine.affected(&many_targets, 8).expect("affected");
    assert!(res.truncated, "expected truncated=true");
    assert!(res.input_truncated, "expected input_truncated=true");
    let reason = res
        .truncation_reason
        .as_deref()
        .expect("expected truncation_reason");
    assert!(
        reason.contains("4096"),
        "expected limit in reason, got: {reason}"
    );

    let text = engine.format_affected(&res, 1000);
    assert!(
        text.contains("INCOMPLETE RESULT"),
        "expected prominent incomplete warning in formatted output:\n{text}"
    );
}

#[test]
fn format_slice_enforces_token_budget_on_huge_single_line_utf8_file() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    // Mix multi-byte UTF-8 chars and ASCII in a single >10KB line.
    let long_line = format!("export const DATA = \"{}\";\n", "αβγδ1234".repeat(1_000));
    write(root, "src/bundle.js", &long_line);

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let slices = engine
        .slice(&["src/bundle.js:1".to_owned()], 0)
        .expect("slice");
    assert!(
        !slices.is_empty(),
        "expected non-empty slice for src/bundle.js"
    );
    let out = engine.format_slice(&slices, 128);
    let toks = fcg_core::budget::estimate_tokens(&out);
    assert!(
        toks <= 128,
        "expected format_slice <= 128 tokens, got {toks} tokens:\n{out}"
    );
    assert!(
        out.contains("truncated"),
        "expected truncation notice in output:\n{out}"
    );
}

#[test]
fn git_affected_handles_unicode_and_spaced_filenames() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    let status = std::process::Command::new("git")
        .current_dir(root)
        .args(["init", "-q"])
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed");

    write(
        root,
        "café.test.ts",
        "export function testCafe() { return 1; }\n",
    );
    write(
        root,
        "my spec.test.ts",
        "export function testSpaced() { return 2; }\n",
    );
    let _ = std::process::Command::new("git")
        .current_dir(root)
        .args(["add", "."])
        .status();
    let _ = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=fcg-test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ])
        .status();

    // Modify both files so `git diff --name-only -z HEAD --` reports them.
    write(
        root,
        "café.test.ts",
        "export function testCafe() { return 42; }\n",
    );
    write(
        root,
        "my spec.test.ts",
        "export function testSpaced() { return 99; }\n",
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    let res = engine
        .affected(&["git:HEAD".to_owned()], 8)
        .expect("affected git:HEAD");
    assert!(
        res.changed_files.iter().any(|f| f == "café.test.ts"),
        "expected café.test.ts in changed_files, got: {:?}",
        res.changed_files
    );
    assert!(
        res.changed_files.iter().any(|f| f == "my spec.test.ts"),
        "expected my spec.test.ts in changed_files, got: {:?}",
        res.changed_files
    );
    assert!(
        res.direct.iter().any(|t| t.file_path == "café.test.ts"),
        "expected café.test.ts in direct affected tests, got: {:?}",
        res.direct
    );
}

#[test]
fn jsx_component_composition_and_css_design_tokens_connect() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    write(
        root,
        "src/styles/theme.css",
        ":root {\n  --color-accent: #10b981;\n  --radius-card: 16px;\n  --commented-out: #000;\n}\n",
    );
    write(
        root,
        "src/components/Button.module.css",
        ".primaryBtn {\n  --btn-pad: 8px;\n  &:hover { color: red; }\n  background: var(--color-accent); /* start\n  border-color: var(--commented-out);\n  */ border-radius: var( --radius-card );\n  --ignored: myvar(--commented-out);\n}\n",
    );
    write(
        root,
        "src/components/Button.tsx",
        "import styles from './Button.module.css';\nexport function Button() {\n  return <button className={styles.primaryBtn}>Go</button>;\n}\n",
    );
    write(
        root,
        "src/components/Dialog.tsx",
        "export const Dialog = { Trigger: () => <button /> };\n",
    );
    write(
        root,
        "src/pages/DashboardPage.tsx",
        "import { Button } from '../components/Button';\nimport { Dialog } from '../components/Dialog';\nexport function DashboardPage() {\n  return <div><Button /><Dialog.Trigger /></div>;\n}\n",
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. JSX component composition: impact on Button & Dialog traces to DashboardPage
    let (btn_callers, _) = engine
        .impact("Button", ImpactDirection::Callers, 2, false)
        .expect("Button impact");
    assert!(
        btn_callers.iter().any(|h| h.symbol == "DashboardPage"),
        "expected DashboardPage in Button impact, got: {btn_callers:?}"
    );
    let (dlg_callers, _) = engine
        .impact("Dialog", ImpactDirection::Callers, 2, false)
        .expect("Dialog impact");
    assert!(
        dlg_callers.iter().any(|h| h.symbol == "DashboardPage"),
        "expected DashboardPage in Dialog impact, got: {dlg_callers:?}"
    );

    // 2. CSS design tokens & CSS modules: find + impact on --color-accent and primaryBtn
    let token_hits = engine
        .find("--color-accent", FindKind::All, None)
        .expect("find --color-accent");
    assert!(
        token_hits.iter().any(|h| h.path.ends_with("theme.css")),
        "expected theme.css in --color-accent symbol search, got: {token_hits:?}"
    );
    let (token_callers, _) = engine
        .impact("--color-accent", ImpactDirection::Callers, 2, false)
        .expect("--color-accent impact");
    assert!(
        token_callers
            .iter()
            .any(|h| h.file_path.ends_with("Button.module.css") && h.symbol == "primaryBtn"),
        "expected Button.module.css::primaryBtn in --color-accent impact, got: {token_callers:?}"
    );
    let (radius_callers, _) = engine
        .impact("--radius-card", ImpactDirection::Callers, 2, false)
        .expect("--radius-card impact");
    assert!(
        radius_callers
            .iter()
            .any(|h| h.file_path.ends_with("Button.module.css") && h.symbol == "primaryBtn"),
        "expected Button.module.css::primaryBtn in --radius-card impact after block comment, got: {radius_callers:?}"
    );
    let (commented_callers, _) = engine
        .impact("--commented-out", ImpactDirection::Callers, 2, false)
        .expect("--commented-out impact");
    assert!(
        !commented_callers
            .iter()
            .any(|h| h.file_path.ends_with("Button.module.css")),
        "did not expect commented/myvar --commented-out in Button.module.css callers, got: {commented_callers:?}"
    );
    let cls_hits = engine
        .find("primaryBtn", FindKind::All, None)
        .expect("find primaryBtn");
    assert!(
        cls_hits
            .iter()
            .any(|h| h.path.ends_with("Button.module.css")),
        "expected Button.module.css in primaryBtn symbol search, got: {cls_hits:?}"
    );
}

#[test]
fn sql_prisma_dockerfile_and_github_actions_connect() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    // 1. SQL schema with IF NOT EXISTS, quoted schema prefix, foreign keys, views, enums
    write(
        root,
        "db/migrations/001_init.sql",
        r#"
CREATE TYPE order_status AS ENUM ('pending', 'paid');

CREATE TABLE IF NOT EXISTS public."users" (
    id BIGINT PRIMARY KEY,
    email TEXT NOT NULL
);

CREATE TABLE invoices (
    id BIGINT PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES public."users"(id),
    status order_status NOT NULL
);

CREATE OR REPLACE VIEW active_invoices AS
SELECT i.id, u.email
FROM invoices i
JOIN users u ON u.id = i.user_id;
"#,
    );

    // 2. Prisma schema linking models, enums, and SQL table via @@map
    write(
        root,
        "prisma/schema.prisma",
        r#"
enum OrderStatus {
  PENDING
  PAID
}

model UserAccount {
  id       Int             @id
  invoices InvoiceRecord[]
  @@map("users")
}

model InvoiceRecord {
  id     Int         @id
  author UserAccount @relation(fields: [userId], references: [id])
  status OrderStatus
}
"#,
    );

    // 3. Multi-stage Dockerfile + local scripts
    write(root, "scripts/start.sh", "#!/bin/sh\necho start\n");
    write(
        root,
        "scripts/check.py",
        "def run_check():\n    return True\n",
    );
    write(
        root,
        "Dockerfile",
        r#"
FROM node:20-alpine AS builder
ARG NODE_ENV=production
COPY scripts/start.sh /app/start.sh

FROM node:20-slim AS runtime
COPY --from=builder /app/start.sh /app/start.sh
EXPOSE 8080
CMD ["sh", "./scripts/start.sh"]
"#,
    );

    // 4. GitHub Actions workflow with job `needs`, reusable workflow, and script `run:`
    write(
        root,
        ".github/workflows/reusable.yml",
        "name: Reusable\non: workflow_call\njobs:\n  sub:\n    runs-on: ubuntu-latest\n",
    );
    write(
        root,
        ".github/workflows/ci.yml",
        r#"
name: CI
on: [push]
jobs:
  lint:
    runs-on: ubuntu-latest
    steps:
      - run: python3 scripts/check.py
  test:
    needs: lint
    uses: ./.github/workflows/reusable.yml
  deploy:
    needs: [lint, test]
    runs-on: ubuntu-latest
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // SQL: `users` extracted cleanly (not "IF"), referenced by `invoices`, `active_invoices`, and Prisma `UserAccount`
    let user_tbl_hits = engine
        .find("users", FindKind::All, None)
        .expect("find users");
    assert!(
        user_tbl_hits
            .iter()
            .any(|h| h.path == "db/migrations/001_init.sql"),
        "expected SQL table users in 001_init.sql, got: {user_tbl_hits:?}"
    );
    let (sql_callers, _) = engine
        .impact("users", ImpactDirection::Callers, 1, false)
        .expect("impact users");
    assert!(
        sql_callers.iter().any(|h| h.symbol == "invoices"),
        "expected SQL FK table invoices in users impact, got: {sql_callers:?}"
    );
    assert!(
        sql_callers.iter().any(|h| h.symbol == "active_invoices"),
        "expected SQL view active_invoices in users impact, got: {sql_callers:?}"
    );
    assert!(
        sql_callers
            .iter()
            .any(|h| h.symbol == "UserAccount" && h.file_path == "prisma/schema.prisma"),
        "expected Prisma model UserAccount via @@map(\"users\") in users impact, got: {sql_callers:?}"
    );

    // Prisma: `UserAccount` and `OrderStatus` impact -> `InvoiceRecord`
    let (prisma_callers, _) = engine
        .impact("UserAccount", ImpactDirection::Callers, 1, false)
        .expect("impact UserAccount");
    assert!(
        prisma_callers.iter().any(|h| h.symbol == "InvoiceRecord"),
        "expected InvoiceRecord in UserAccount impact, got: {prisma_callers:?}"
    );
    let (enum_callers, _) = engine
        .impact("OrderStatus", ImpactDirection::Callers, 1, false)
        .expect("impact OrderStatus");
    assert!(
        enum_callers.iter().any(|h| h.symbol == "InvoiceRecord"),
        "expected InvoiceRecord in OrderStatus impact, got: {enum_callers:?}"
    );

    // Dockerfile: `builder` stage -> `runtime` stage, `port:8080`, and `scripts/start.sh` -> `Dockerfile`
    let (stage_callers, _) = engine
        .impact("builder", ImpactDirection::Callers, 1, false)
        .expect("impact builder");
    assert!(
        stage_callers
            .iter()
            .any(|h| h.symbol == "runtime" && h.file_path == "Dockerfile"),
        "expected runtime stage in builder impact, got: {stage_callers:?}"
    );
    let port_hits = engine
        .find("port:8080", FindKind::All, None)
        .expect("find port:8080");
    assert!(
        port_hits.iter().any(|h| h.path == "Dockerfile"),
        "expected Dockerfile in port:8080 search, got: {port_hits:?}"
    );
    let (start_callers, _) = engine
        .impact("scripts/start.sh", ImpactDirection::Callers, 1, false)
        .expect("impact scripts/start.sh");
    assert!(
        start_callers.iter().any(|h| h.file_path == "Dockerfile"),
        "expected Dockerfile in scripts/start.sh callers, got: {start_callers:?}"
    );

    // GitHub Actions: `lint` -> `test`/`deploy`, `scripts/check.py` -> `ci.yml`, `reusable.yml` -> `ci.yml`
    let (lint_callers, _) = engine
        .impact("lint", ImpactDirection::Callers, 1, false)
        .expect("impact lint");
    assert!(
        lint_callers
            .iter()
            .any(|h| h.symbol == "test" && h.file_path == ".github/workflows/ci.yml"),
        "expected test job in lint impact, got: {lint_callers:?}"
    );
    assert!(
        lint_callers
            .iter()
            .any(|h| h.symbol == "deploy" && h.file_path == ".github/workflows/ci.yml"),
        "expected deploy job in lint impact, got: {lint_callers:?}"
    );
    let (check_callers, _) = engine
        .impact("scripts/check.py", ImpactDirection::Callers, 1, false)
        .expect("impact scripts/check.py");
    assert!(
        check_callers
            .iter()
            .any(|h| h.file_path == ".github/workflows/ci.yml"),
        "expected ci.yml in scripts/check.py callers, got: {check_callers:?}"
    );
    let (reusable_callers, _) = engine
        .impact(
            ".github/workflows/reusable.yml",
            ImpactDirection::Callers,
            1,
            false,
        )
        .expect("impact reusable.yml");
    assert!(
        reusable_callers
            .iter()
            .any(|h| h.file_path == ".github/workflows/ci.yml"),
        "expected ci.yml in reusable.yml callers, got: {reusable_callers:?}"
    );
}

#[test]
fn kotlin_and_swift_ast_extraction_and_resolution() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    write(
        root,
        "android/com/acme/AuthRepo.kt",
        r#"package com.acme

interface TokenStore {
    fun loadToken(): String
}

class AuthRepo : TokenStore {
    override fun loadToken(): String {
        return "tok"
    }
}
"#,
    );

    write(
        root,
        "android/com/acme/LoginUseCase.kt",
        r#"package com.acme

import com.acme.AuthRepo

class LoginUseCase(private val repo: AuthRepo) {
    fun execute(): String {
        return repo.loadToken()
    }
}
"#,
    );

    write(
        root,
        "ios/Sources/Core/SessionStore.swift",
        r#"protocol SessionStoring {
    func fetchSession() -> String
}

struct SessionStore: SessionStoring {
    init() {}
    func fetchSession() -> String {
        return "ok"
    }
}
"#,
    );

    write(
        root,
        "ios/Sources/App/HomeViewModel.swift",
        r#"import Core

final class HomeViewModel {
    let store = SessionStore()
    func onAppear() -> String {
        return store.fetchSession()
    }
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Kotlin: LoginUseCase.kt imports AuthRepo.kt and calls loadToken
    let (kt_callers, _) = engine
        .impact("loadToken", ImpactDirection::Callers, 1, false)
        .expect("impact loadToken");
    assert!(
        kt_callers
            .iter()
            .any(|h| h.file_path == "android/com/acme/LoginUseCase.kt"),
        "expected Kotlin LoginUseCase.kt to call loadToken, got: {kt_callers:?}"
    );

    // Kotlin: AuthRepo implements TokenStore
    let (kt_impact, _) = engine
        .impact("TokenStore", ImpactDirection::Callers, 2, false)
        .expect("impact TokenStore");
    assert!(
        kt_impact
            .iter()
            .any(|h| h.file_path == "android/com/acme/AuthRepo.kt"),
        "expected Kotlin AuthRepo.kt to reference TokenStore, got: {kt_impact:?}"
    );

    // Swift: HomeViewModel.swift calls fetchSession across files without explicit file import
    let (sw_callers, _) = engine
        .impact("fetchSession", ImpactDirection::Callers, 1, false)
        .expect("impact fetchSession");
    assert!(
        sw_callers
            .iter()
            .any(|h| h.file_path == "ios/Sources/App/HomeViewModel.swift"),
        "expected Swift HomeViewModel.swift to call fetchSession, got: {sw_callers:?}"
    );

    // Swift: SessionStore conforms to SessionStoring
    let (sw_impact, _) = engine
        .impact("SessionStoring", ImpactDirection::Callers, 2, false)
        .expect("impact SessionStoring");
    assert!(
        sw_impact
            .iter()
            .any(|h| h.file_path == "ios/Sources/Core/SessionStore.swift"),
        "expected Swift SessionStore.swift to conform to SessionStoring, got: {sw_impact:?}"
    );
}

#[test]
fn proto_graphql_and_terraform_extractors_connect() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    write(
        root,
        "proto/common.proto",
        r#"syntax = "proto3";
message Money {
  int64 cents = 1;
}
"#,
    );

    write(
        root,
        "proto/billing.proto",
        r#"syntax = "proto3";
import "proto/common.proto";

message ChargeRequest {
  Money amount = 1;
}

message ChargeResponse {
  bool ok = 1;
}

service BillingService {
  rpc ChargeCard(ChargeRequest) returns (ChargeResponse);
}
"#,
    );

    write(
        root,
        "schema/api.graphql",
        r#"interface Node {
  id: ID!
}

type Invoice implements Node {
  id: ID!
  total: Int!
}

type Query {
  invoice(id: ID!): Invoice
}
"#,
    );

    write(
        root,
        "infra/modules/vpc/main.tf",
        r#"resource "aws_vpc" "main" {
  cidr_block = "10.0.0.0/16"
}
"#,
    );

    write(
        root,
        "infra/main.tf",
        r#"variable "env" {
  type = string
}

module "vpc" {
  source = "./modules/vpc"
}

resource "aws_s3_bucket" "uploads" {
  bucket = var.env
}

output "bucket_arn" {
  value = aws_s3_bucket.uploads.arn
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // Protobuf: ChargeRequest references Money, and grpc:BillingService.ChargeCard references ChargeRequest
    let (money_callers, _) = engine
        .impact("Money", ImpactDirection::Callers, 1, false)
        .expect("impact Money");
    assert!(
        money_callers
            .iter()
            .any(|h| h.file_path == "proto/billing.proto" && h.symbol == "ChargeRequest"),
        "expected ChargeRequest to reference Money, got: {money_callers:?}"
    );
    let (req_callers, _) = engine
        .impact("ChargeRequest", ImpactDirection::Callers, 1, false)
        .expect("impact ChargeRequest");
    assert!(
        req_callers
            .iter()
            .any(|h| h.symbol == "grpc:BillingService.ChargeCard"),
        "expected grpc:BillingService.ChargeCard to reference ChargeRequest, got: {req_callers:?}"
    );

    // GraphQL: gql:Query.invoice references Invoice, Invoice implements Node
    let (inv_callers, _) = engine
        .impact("Invoice", ImpactDirection::Callers, 1, false)
        .expect("impact Invoice");
    assert!(
        inv_callers.iter().any(|h| h.symbol == "gql:Query.invoice"),
        "expected gql:Query.invoice to reference Invoice, got: {inv_callers:?}"
    );

    // Terraform: aws_s3_bucket.uploads references var.env, output.bucket_arn references aws_s3_bucket.uploads
    let (var_callers, _) = engine
        .impact("var.env", ImpactDirection::Callers, 1, false)
        .expect("impact var.env");
    assert!(
        var_callers
            .iter()
            .any(|h| h.symbol == "aws_s3_bucket.uploads"),
        "expected aws_s3_bucket.uploads to reference var.env, got: {var_callers:?}"
    );
    let (bucket_callers, _) = engine
        .impact("aws_s3_bucket.uploads", ImpactDirection::Callers, 1, false)
        .expect("impact aws_s3_bucket.uploads");
    assert!(
        bucket_callers
            .iter()
            .any(|h| h.symbol == "output.bucket_arn"),
        "expected output.bucket_arn to reference aws_s3_bucket.uploads, got: {bucket_callers:?}"
    );
}

#[test]
fn audit_regressions_kotlin_schemas_and_cas_invalidation() {
    let dir = tempfile::tempdir().expect("tempdir");

    // 1. Kotlin: body containing "@Test" string must not mark function as test,
    //    and annotation containing "interface " must not misclassify class as interface.
    let kt_src = r#"
@Suppress("interface ")
class PaymentRunner {
    fun renderHelp(): String {
        return "Annotate tests with @Test"
    }

    @Test
    fun checksBilling() {
        renderHelp()
    }
}
"#;
    let parsed_kt =
        fcg_core::extract::extract_file("src/PaymentRunner.kt", kt_src.as_bytes(), true);
    let cls = parsed_kt
        .symbols
        .iter()
        .find(|s| s.name == "PaymentRunner")
        .expect("PaymentRunner class");
    assert_eq!(cls.kind, fcg_core::ir::SymbolKind::Class);

    let render_help = parsed_kt
        .symbols
        .iter()
        .find(|s| s.name == "renderHelp")
        .expect("renderHelp fn");
    assert_eq!(render_help.flags & fcg_core::ir::SYM_FLAG_IS_TEST, 0);

    let checks = parsed_kt
        .symbols
        .iter()
        .find(|s| s.name == "checksBilling")
        .expect("checksBilling fn");
    assert_ne!(checks.flags & fcg_core::ir::SYM_FLAG_IS_TEST, 0);

    // 2. Protobuf: reject traversal import, keep safe import.
    let proto_src = r#"
syntax = "proto3";
import "../../etc/passwd";
import "common/types.proto";
message Order {
    string id = 1;
}
"#;
    let parsed_proto =
        fcg_core::extract::extract_file("proto/order.proto", proto_src.as_bytes(), true);
    assert!(parsed_proto
        .imports
        .iter()
        .any(|i| i.specifier == "common/types.proto"));
    assert!(!parsed_proto
        .imports
        .iter()
        .any(|i| i.specifier.contains("passwd")));

    // 3. GraphQL: inline `#` comment after implements/union must not leak into type refs.
    let gql_src = r#"
type User implements Node # primary user entity
{
    id: ID!
}
union SearchResult = User | Order # search union
"#;
    let parsed_gql = fcg_core::extract::extract_file("schema.graphql", gql_src.as_bytes(), true);
    assert!(parsed_gql.type_refs.iter().any(|r| r.target_name == "Node"));
    assert!(parsed_gql
        .type_refs
        .iter()
        .any(|r| r.target_name == "Order"));
    assert!(!parsed_gql
        .type_refs
        .iter()
        .any(|r| r.target_name == "primary" || r.target_name == "search"));

    // 4. Terraform: `#` and `}` inside quoted string must not break block or drop refs.
    let tf_src = r##"
resource "aws_s3_bucket" "assets" {
    tags = {
        color = "#ffffff"
        note  = "brace } inside string"
    }
    bucket = var.bucket_name
}
"##;
    let parsed_tf = fcg_core::extract::extract_file("infra/main.tf", tf_src.as_bytes(), true);
    assert!(parsed_tf
        .symbols
        .iter()
        .any(|s| s.name == "aws_s3_bucket.assets"));
    assert!(parsed_tf
        .calls
        .iter()
        .any(|c| c.callee == "var.bucket_name"));

    // 5. CAS: stale FCGBLB02 blob on disk is treated as a miss and overwritten with FCGBLB03.
    let cas = fcg_core::cas::CasStore::open(&dir.path().join("cas")).expect("cas open");
    let hash = *blake3::hash(b"hello world").as_bytes();
    let blob_path = cas.blob_path(&hash);
    std::fs::create_dir_all(blob_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&blob_path, b"FCGBLB02stale").expect("write stale blob");

    assert!(
        !cas.contains(&hash),
        "stale FCGBLB02 blob must not count as a hit"
    );
    cas.put_blobs(&[fcg_core::cas::NewCasBlob {
        hash,
        size: 11,
        flags: 0,
        parsed: fcg_core::ir::ParsedFile::empty(fcg_core::ir::Lang::Text, b"hello world"),
        trigrams: Vec::new(),
    }])
    .expect("overwrite stale blob");
    assert!(
        cas.contains(&hash),
        "new FCGBLB03 blob must be written over stale blob"
    );
    let loaded = cas.load_blobs(&[hash]).expect("load");
    assert!(loaded.contains_key(&hash));
}

#[test]
fn common_symbol_names_avoid_unrelated_callers_and_support_disambiguation() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();

    write(
        root,
        "src/ui/button.ts",
        r#"
export function render() {
    return "<button/>";
}
"#,
    );
    write(
        root,
        "src/ui/page.ts",
        r#"
import { render } from "./button";
export function mountPage() {
    return render();
}
"#,
    );
    write(
        root,
        "src/legacy/table.ts",
        r#"
function render() {
    return "<table/>";
}
"#,
    );
    write(
        root,
        "src/legacy/app.ts",
        r#"
export function runLegacy() {
    return render();
}
"#,
    );
    write(
        root,
        "src/other/logger.ts",
        r#"
export function logStuff(client: any) {
    console.log("hi");
    client.render();
    render();
}
"#,
    );
    write(
        root,
        "server/template.py",
        r#"
def render():
    return "html"

def view():
    return render()
"#,
    );
    write(
        root,
        "src/services/pool.ts",
        r#"
export class ServiceA {
    close() { return 1; }
}
export class ServiceB {
    close() { return 2; }
}
export function stopA(a: ServiceA) {
    return a.close();
}
export function stopB(b: ServiceB) {
    return b.close();
}
"#,
    );

    let engine = Engine::open(root).expect("open");
    engine.sync().expect("sync");

    // 1. Bare common symbol name prefers exported symbols and excludes unimported/method callers.
    let (callers, _) = engine
        .impact("render", ImpactDirection::Callers, 1, false)
        .expect("impact render");
    assert!(
        callers.iter().any(|h| h.symbol == "mountPage"),
        "expected mountPage in render callers, got: {callers:?}"
    );
    assert!(
        !callers
            .iter()
            .any(|h| matches!(h.symbol.as_str(), "logStuff" | "runLegacy")),
        "unrelated callers must not appear for common symbol `render`, got: {callers:?}"
    );

    // 1b. `path#Symbol` disambiguates even when multiple files export `render`.
    let (ui_callers, _) = engine
        .impact(
            "src/ui/button.ts#render",
            ImpactDirection::Callers,
            1,
            false,
        )
        .expect("impact src/ui/button.ts#render");
    assert!(
        ui_callers.iter().any(|h| h.symbol == "mountPage"),
        "expected mountPage for src/ui/button.ts#render, got: {ui_callers:?}"
    );
    assert!(
        !ui_callers.iter().any(|h| h.symbol == "view"),
        "Python view must not appear for src/ui/button.ts#render, got: {ui_callers:?}"
    );

    // 2. `path#Symbol` targets the specific file's symbol in `impact`.
    let (legacy_callers, _) = engine
        .impact(
            "src/legacy/table.ts#render",
            ImpactDirection::Callers,
            1,
            false,
        )
        .expect("impact path#Symbol");
    assert!(
        legacy_callers.iter().any(|h| h.symbol == "runLegacy"),
        "expected runLegacy for src/legacy/table.ts#render, got: {legacy_callers:?}"
    );
    assert!(
        !legacy_callers.iter().any(|h| h.symbol == "mountPage"),
        "mountPage must not appear for src/legacy/table.ts#render, got: {legacy_callers:?}"
    );

    // 3. `Type.method` disambiguates same-named methods across classes.
    let (a_callers, _) = engine
        .impact("ServiceA.close", ImpactDirection::Callers, 1, false)
        .expect("impact ServiceA.close");
    assert!(
        a_callers.iter().any(|h| h.symbol == "stopA"),
        "expected stopA for ServiceA.close, got: {a_callers:?}"
    );
    assert!(
        !a_callers.iter().any(|h| h.symbol == "stopB"),
        "stopB must not appear for ServiceA.close, got: {a_callers:?}"
    );
}

#[test]
fn cached_graph_rechecks_live_ignore_rules_for_text_and_slices() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    write(root, "src/notes.txt", "visible marker");
    let engine = Engine::open(root).unwrap().with_no_sync(true);
    engine.sync().unwrap();
    let spans = ["src/notes.txt:1".to_owned()];
    assert_eq!(engine.slice(&spans, 0).unwrap().len(), 1);
    assert!(!engine
        .find("marker", FindKind::Text, None)
        .unwrap()
        .is_empty());
    write(root, "src/.fcgignore", "notes.txt\n");
    write(root, "src/notes.txt", "private marker");
    assert!(engine.slice(&spans, 0).unwrap().is_empty());
    assert!(engine
        .find("marker", FindKind::Text, None)
        .unwrap()
        .is_empty());
}

#[test]
fn identical_bytes_do_not_share_path_dependent_extraction() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let sql = "CREATE TABLE customer (id INT);";
    write(root, "a.sql", sql);
    let engine = Engine::open(root).unwrap();
    engine.sync().unwrap();
    write(root, "notes.txt", sql);
    assert_eq!(engine.sync().unwrap().cas_misses, 1);
    assert!(engine.outline(&["notes.txt".into()], 2).unwrap().is_empty());
    assert_eq!(engine.outline(&["a.sql".into()], 2).unwrap().len(), 1);
}

#[test]
fn unresolved_this_does_not_dispatch_to_a_sibling_class() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "code.ts",
        "class A { run() { this.save(); } }\nclass B { save() {} invoke() { this.save(); } }",
    );
    let engine = Engine::open(dir.path()).unwrap();
    let (hits, _) = engine
        .impact("B.save", ImpactDirection::Callers, 1, false)
        .unwrap();
    assert!(hits.iter().any(|h| h.symbol == "invoke"));
    assert!(!hits.iter().any(|h| h.symbol == "run"));
}

#[test]
fn common_method_buckets_preserve_typed_dispatch() {
    let dir = TempDir::new().unwrap();
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!("class C{i} {{ save() {{}} }}\n"));
    }
    src.push_str(
        "function typed(c: C199) { c.save(); }\nfunction unknown(obj: any) { obj.save(); }",
    );
    write(dir.path(), "code.ts", &src);
    let engine = Engine::open(dir.path()).unwrap();
    let (hits, _) = engine
        .impact("C199.save", ImpactDirection::Callers, 1, false)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].symbol, "typed");
}

#[test]
fn test_only_targets_require_explicit_opt_in() {
    let dir = TempDir::new().unwrap();
    write(
        dir.path(),
        "tests/helper.ts",
        "export function testHelper() {}",
    );
    write(
        dir.path(),
        "app.ts",
        "import { testHelper } from './tests/helper';\nexport function run() { testHelper(); }",
    );
    let engine = Engine::open(dir.path()).unwrap();
    for target in [
        "testHelper",
        "tests/helper.ts#testHelper",
        "tests/helper.ts",
    ] {
        let hits = |include| {
            engine
                .impact(target, ImpactDirection::Callers, 1, include)
                .unwrap()
                .0
        };
        assert!(hits(false).is_empty(), "{target}");
        assert!(hits(true).iter().any(|h| h.symbol == "run"), "{target}");
    }
    assert!(engine
        .trace("run", "testHelper", 2, 1, false)
        .unwrap()
        .paths
        .is_empty());
    assert!(!engine
        .trace("run", "testHelper", 2, 1, true)
        .unwrap()
        .paths
        .is_empty());
}

#[cfg(unix)]
#[test]
fn binary_probe_rejects_fifo_without_a_writer() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("pipe");
    assert!(std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tx.send(fcg_core::walker::is_likely_binary(&path).is_err())
            .unwrap()
    });
    assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap());
}
