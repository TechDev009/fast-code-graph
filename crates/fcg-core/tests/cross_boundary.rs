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
