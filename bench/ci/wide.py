#!/usr/bin/env python3
"""Draws twenty repositories over the fifteen languages both fcg and CodeGraph read.

    wide.py <seed>     print one line per repository: language repo dir extensions

The seed is the hash of the commit that added this pool, which did not exist while the pool was
written. Repositories fcg was developed or measured against are left out.
"""
import random
import sys

# (repository, directory with the sources), eight per language.
POOL = {
    "typescript": ("ts,tsx", [("TanStack/query", "packages"), ("drizzle-team/drizzle-orm", "drizzle-orm/src"),
                              ("trpc/trpc", "packages"), ("vuejs/core", "packages"),
                              ("reduxjs/redux-toolkit", "packages"), ("ReactiveX/rxjs", "packages"),
                              ("typeorm/typeorm", "src"), ("mobxjs/mobx", "packages")]),
    "javascript": ("js", [("expressjs/express", "."), ("chartjs/Chart.js", "src"), ("moment/moment", "src"),
                          ("preactjs/preact", "src"), ("socketio/socket.io", "packages"), ("mochajs/mocha", "lib"),
                          ("eslint/eslint", "lib"), ("mozilla/pdf.js", "src")]),
    "rust": ("rs", [("BurntSushi/ripgrep", "."), ("clap-rs/clap", "."), ("crossbeam-rs/crossbeam", "."),
                    ("hyperium/tonic", "."), ("rustls/rustls", "."), ("sharkdp/bat", "."), ("sharkdp/fd", "."),
                    ("tokio-rs/tracing", ".")]),
    "python": ("py", [("psf/requests", "."), ("pallets/click", "."), ("encode/starlette", "."),
                      ("celery/celery", "."), ("scrapy/scrapy", "."), ("aio-libs/aiohttp", "."),
                      ("fastapi/fastapi", "fastapi"), ("pydantic/pydantic", "pydantic")]),
    "go": ("go", [("spf13/cobra", "."), ("go-chi/chi", "."), ("labstack/echo", "."), ("gofiber/fiber", "."),
                  ("uber-go/zap", "."), ("sirupsen/logrus", "."), ("charmbracelet/bubbletea", "."),
                  ("go-gorm/gorm", ".")]),
    "java": ("java", [("square/retrofit", "."), ("junit-team/junit-framework", "."),
                      ("mockito/mockito", "."), ("FasterXML/jackson-databind", "src"),
                      ("apache/commons-lang", "src"), ("google/gson", "."), ("ReactiveX/RxJava", "src"),
                      ("resilience4j/resilience4j", ".")]),
    "c": ("c,h", [("curl/curl", "lib"), ("libuv/libuv", "src"), ("jqlang/jq", "src"), ("tmux/tmux", "."),
                  ("nginx/nginx", "src"), ("memcached/memcached", "."), ("libgit2/libgit2", "src"),
                  ("allinurl/goaccess", "src")]),
    "cpp": ("cc,cpp,cxx,h,hpp,hh", [("fmtlib/fmt", "."), ("gabime/spdlog", "."), ("google/googletest", "."),
                                    ("catchorg/Catch2", "src"), ("google/re2", "."), ("google/benchmark", "src"),
                                    ("nlohmann/json", "include"), ("gflags/gflags", ".")]),
    "csharp": ("cs", [("App-vNext/Polly", "src"), ("serilog/serilog", "src"), ("jbogard/MediatR", "src"),
                      ("FluentValidation/FluentValidation", "src"), ("DapperLib/Dapper", "."),
                      ("restsharp/RestSharp", "src"), ("AutoFixture/AutoFixture", "Src"),
                      ("dotnet/BenchmarkDotNet", "src")]),
    "ruby": ("rb", [("sinatra/sinatra", "."), ("jekyll/jekyll", "lib"), ("heartcombo/devise", "."),
                    ("sidekiq/sidekiq", "lib"), ("puma/puma", "lib"), ("faker-ruby/faker", "lib"),
                    ("rubocop/rubocop", "lib"), ("jnunemaker/httparty", ".")]),
    "php": ("php", [("guzzle/guzzle", "src"), ("symfony/console", "."), ("composer/composer", "src"),
                    ("Seldaek/monolog", "src"), ("slimphp/Slim", "."), ("sebastianbergmann/phpunit", "src"),
                    ("thephpleague/flysystem", "src"), ("briannesbitt/Carbon", "src")]),
    "kotlin": ("kt", [("square/okio", "."), ("square/moshi", "."), ("coil-kt/coil", "."), ("arrow-kt/arrow", "."),
                      ("Kotlin/kotlinx.coroutines", "."), ("ktorio/ktor", "."), ("Kotlin/kotlinx.serialization", "."),
                      ("cashapp/sqldelight", ".")]),
    "swift": ("swift", [("Alamofire/Alamofire", "Source"), ("onevcat/Kingfisher", "Sources"),
                        ("vapor/vapor", "Sources"), ("apple/swift-argument-parser", "Sources"),
                        ("ReactiveX/RxSwift", "RxSwift"), ("SnapKit/SnapKit", "Sources"),
                        ("pointfreeco/swift-composable-architecture", "Sources"), ("apple/swift-nio", "Sources")]),
    "scala": ("scala", [("typelevel/cats", "."), ("zio/zio", "."), ("gatling/gatling", "."), ("http4s/http4s", "."),
                        ("com-lihaoyi/os-lib", "."), ("circe/circe", "."), ("typelevel/fs2", "."),
                        ("playframework/playframework", ".")]),
    "lua": ("lua", [("nvim-lua/plenary.nvim", "lua"), ("luarocks/luarocks", "src"), ("folke/lazy.nvim", "lua"),
                    ("hrsh7th/nvim-cmp", "lua"), ("lunarmodules/Penlight", "lua"),
                    ("nvim-telescope/telescope.nvim", "lua"), ("Kong/kong", "kong"), ("folke/snacks.nvim", "lua")]),
}


def draw(seed):
    """Per language, the repositories drawn, then the rest in the order they would replace one."""
    rng = random.Random(seed)
    twice = set(rng.sample(sorted(POOL), 20 - len(POOL)))
    drawn = {}
    for language, (_, repos) in POOL.items():
        order = rng.sample(repos, len(repos))
        take = 2 if language in twice else 1
        drawn[language] = order[:take], order[take:]
    return drawn


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    for language, (picked, reserve) in draw(sys.argv[1]).items():
        for repo, directory in picked:
            print(language, repo, directory, POOL[language][0])
        print(f"# {language} reserve: {' '.join(repo for repo, _ in reserve[:3])}")
