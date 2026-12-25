#!/usr/bin/env python3
"""Draws twenty repositories over the fifteen languages both fcg and CodeGraph read.

    wide.py <seed> [language...]   print one line per repository: language repo extensions.
                                   Naming languages draws one repository for each.

The seed is the hash of the commit that added this pool, which did not exist while the pool was
written. Repositories fcg was developed or measured against are left out, including every one an
earlier draw ran. Each is indexed from its root, so the config that resolves its imports is there.
"""
import random
import sys

# Run by an earlier draw, so no longer unseen.
USED = {
    "drizzle-team/drizzle-orm", "expressjs/express", "eslint/eslint", "preactjs/preact", "crossbeam-rs/crossbeam",
    "encode/starlette", "go-gorm/gorm", "mockito/mockito", "nginx/nginx", "google/benchmark", "DapperLib/Dapper",
    "sidekiq/sidekiq", "sinatra/sinatra", "symfony/console", "square/moshi", "cashapp/sqldelight",
    "Alamofire/Alamofire", "http4s/http4s", "typelevel/cats", "nvim-telescope/telescope.nvim",
    "lunarmodules/Penlight",
    "vuejs/core", "chartjs/Chart.js", "rustls/rustls", "celery/celery", "scrapy/scrapy", "spf13/cobra",
    "junit-team/junit-framework", "libgit2/libgit2", "gflags/gflags", "nlohmann/json", "restsharp/RestSharp",
    "jbogard/MediatR", "faker-ruby/faker", "sebastianbergmann/phpunit", "Kotlin/kotlinx.serialization",
    "coil-kt/coil", "onevcat/Kingfisher", "SnapKit/SnapKit", "apple/swift-argument-parser", "zio/zio",
    "folke/lazy.nvim",
    "reduxjs/redux-toolkit", "mochajs/mocha", "jnunemaker/httparty", "slimphp/Slim",
    "typeorm/typeorm", "moment/moment", "mozilla/pdf.js", "socketio/socket.io", "sharkdp/bat", "fastapi/fastapi",
    "aio-libs/aiohttp", "uber-go/zap", "square/retrofit", "google/gson", "curl/curl", "google/re2",
    "AutoFixture/AutoFixture", "heartcombo/devise", "jekyll/jekyll", "thephpleague/flysystem", "ktorio/ktor",
    "square/okio", "ReactiveX/RxSwift", "typelevel/fs2", "folke/snacks.nvim",
    "TanStack/query", "Leaflet/Leaflet", "caolan/async", "BurntSushi/ripgrep", "sharkdp/fd", "psf/requests",
    "labstack/echo", "charmbracelet/bubbletea", "FasterXML/jackson-databind", "tmux/tmux", "fmtlib/fmt",
    "serilog/serilog", "FluentValidation/FluentValidation", "rack/rack", "guzzle/guzzle", "composer/composer",
    "arrow-kt/arrow", "vapor/vapor", "gatling/gatling", "playframework/playframework", "hrsh7th/nvim-cmp",
    "date-fns/date-fns", "winstonjs/winston", "tokio-rs/tracing", "serde-rs/serde", "pytest-dev/pytest",
    "pallets/click", "spf13/viper", "go-chi/chi", "square/javapoet", "allinurl/goaccess", "zeromq/libzmq",
    "google/googletest", "dotnet/BenchmarkDotNet", "HangfireIO/Hangfire", "carrierwaveuploader/carrierwave",
    "twigphp/Twig", "square/okhttp", "Quick/Nimble", "softwaremill/sttp", "folke/trouble.nvim",
    "vitejs/vite", "mobxjs/mobx", "fastify/fastify", "hyperium/hyper", "tornadoweb/tornado",
    "stretchr/testify", "JodaOrg/joda-time", "nanomsg/nng", "CLIUtils/CLI11", "autofac/Autofac", "puma/puma",
    "lostisland/faraday", "Seldaek/monolog", "pinterest/ktlint", "Kotlin/kotlinx.coroutines",
    "pointfreeco/swift-composable-architecture", "apple/swift-nio", "com-lihaoyi/upickle", "com-lihaoyi/os-lib",
    "nvim-lualine/lualine.nvim",
    "trpc/trpc", "vitest-dev/vitest", "highlightjs/highlight.js", "clap-rs/clap", "pydantic/pydantic",
    "uber-go/fx", "apache/commons-lang", "libevent/libevent", "jqlang/jq", "gabime/spdlog", "catchorg/Catch2",
    "devlooped/moq", "nunit/nunit", "hanami/hanami", "rubocop/rubocop", "symfony/http-foundation",
    "cashapp/paparazzi", "ajalt/clikt", "Moya/Moya", "circe/circe", "lewis6991/gitsigns.nvim",
    "vercel/swr", "pmndrs/zustand",
    "TanStack/table", "lodash/lodash", "jquery/jquery", "hyperium/tonic",
    "sqlalchemy/sqlalchemy", "gofiber/fiber", "apache/commons-collections", "DaveGamble/cJSON",
    "libuv/libuv", "jbeder/yaml-cpp", "App-vNext/Polly", "teamcapybara/capybara",
    "doctrine/dbal", "nikic/PHP-Parser", "detekt/detekt", "square/leakcanary",
    "apple/swift-collections", "typelevel/cats-effect", "scalameta/scalafmt", "folke/which-key.nvim",
    "immerjs/immer", "koajs/koa", "dtolnay/anyhow", "psf/black", "sirupsen/logrus", "urfave/cli", "ReactiveX/RxJava", "jhy/jsoup", "madler/zlib", "lz4/lz4", "google/glog", "JoshClose/CsvHelper", "ruby-grape/grape", "briannesbitt/Carbon", "vlucas/phpdotenv", "Kotlin/dokka", "hummingbird-project/hummingbird", "typelevel/skunk", "nvim-neo-tree/neo-tree.nvim", "luarocks/luarocks",
}

# At least eight per language; more are added as draws use them up.
POOL = {
    "typescript": ("ts,tsx", ["TanStack/query", "drizzle-team/drizzle-orm",
                              "trpc/trpc", "vuejs/core",
                              "reduxjs/redux-toolkit", "ReactiveX/rxjs",
                              "typeorm/typeorm", "mobxjs/mobx",
                      "TanStack/table", "date-fns/date-fns", "vitejs/vite",
                      "vercel/swr", "vitest-dev/vitest", "pmndrs/zustand",
                      "immerjs/immer",
                      "colinhacks/zod", "honojs/hono", "statelyai/xstate", "ianstormtaylor/superstruct"]),
    "javascript": ("js", ["expressjs/express", "chartjs/Chart.js", "moment/moment",
                          "preactjs/preact", "socketio/socket.io", "mochajs/mocha",
                          "eslint/eslint", "mozilla/pdf.js", "fastify/fastify", "koajs/koa",
                          "highlightjs/highlight.js", "caolan/async", "winstonjs/winston", "jquery/jquery",
                          "hapijs/joi", "Leaflet/Leaflet", "lodash/lodash",
                      "iamkun/dayjs", "ramda/ramda"]),
    "rust": ("rs", ["BurntSushi/ripgrep", "clap-rs/clap", "crossbeam-rs/crossbeam",
                    "hyperium/tonic", "rustls/rustls", "sharkdp/bat", "sharkdp/fd",
                    "tokio-rs/tracing",
                      "serde-rs/serde", "hyperium/hyper",
                      "rust-lang/regex", "rust-lang/log", "dtolnay/anyhow",
                      "dtolnay/syn"]),
    "python": ("py", ["psf/requests", "pallets/click", "encode/starlette",
                      "celery/celery", "scrapy/scrapy", "aio-libs/aiohttp",
                      "fastapi/fastapi", "pydantic/pydantic",
                      "pytest-dev/pytest", "Textualize/rich", "encode/httpx", "tornadoweb/tornado",
                      "psf/black", "sqlalchemy/sqlalchemy",
                      "Delgan/loguru"]),
    "go": ("go", ["spf13/cobra", "go-chi/chi", "labstack/echo", "gofiber/fiber",
                  "uber-go/zap", "sirupsen/logrus", "charmbracelet/bubbletea",
                  "go-gorm/gorm",
                  "urfave/cli", "stretchr/testify", "spf13/viper",
                      "go-playground/validator", "uber-go/fx",
                      "gorilla/mux",
                      "rs/zerolog", "julienschmidt/httprouter"]),
    "java": ("java", ["square/retrofit", "junit-team/junit-framework",
                      "mockito/mockito", "FasterXML/jackson-databind",
                      "apache/commons-lang", "google/gson", "ReactiveX/RxJava",
                      "resilience4j/resilience4j",
                      "square/javapoet", "JodaOrg/joda-time", "apache/commons-collections", "jhy/jsoup", "mybatis/mybatis-3",
                      "apache/commons-io", "FasterXML/jackson-core"]),
    "c": ("c,h", ["curl/curl", "libuv/libuv", "jqlang/jq", "tmux/tmux",
                  "nginx/nginx", "memcached/memcached", "libgit2/libgit2",
                  "allinurl/goaccess",
                  "libevent/libevent", "nanomsg/nng", "DaveGamble/cJSON", "redis/hiredis", "madler/zlib",
                      "lz4/lz4",
                      "nghttp2/nghttp2", "libarchive/libarchive"]),
    "cpp": ("cc,cpp,cxx,h,hpp,hh", ["fmtlib/fmt", "gabime/spdlog", "google/googletest",
                                    "catchorg/Catch2", "google/re2", "google/benchmark",
                                    "nlohmann/json", "gflags/gflags",
                      "CLIUtils/CLI11", "jbeder/yaml-cpp", "zeromq/libzmq",
                      "taskflow/taskflow", "google/glog", "USCiLab/cereal",
                      "p-ranav/argparse"]),
    "csharp": ("cs", ["App-vNext/Polly", "serilog/serilog", "jbogard/MediatR",
                      "FluentValidation/FluentValidation", "DapperLib/Dapper",
                      "restsharp/RestSharp", "AutoFixture/AutoFixture",
                      "dotnet/BenchmarkDotNet",
                      "devlooped/moq", "nunit/nunit", "HangfireIO/Hangfire",
                      "JoshClose/CsvHelper", "autofac/Autofac", "NLog/NLog", "xunit/xunit",
                      "fluentassertions/fluentassertions"]),
    "ruby": ("rb", ["sinatra/sinatra", "jekyll/jekyll", "heartcombo/devise",
                    "sidekiq/sidekiq", "puma/puma", "faker-ruby/faker",
                    "rubocop/rubocop", "jnunemaker/httparty", "lostisland/faraday", "rack/rack",
                    "carrierwaveuploader/carrierwave", "thoughtbot/factory_bot",
                      "ruby-grape/grape", "teamcapybara/capybara", "hanami/hanami", "ruby/rake",
                      "rails/thor"]),
    "php": ("php", ["guzzle/guzzle", "symfony/console", "composer/composer",
                    "Seldaek/monolog", "slimphp/Slim", "sebastianbergmann/phpunit",
                    "thephpleague/flysystem", "briannesbitt/Carbon",
                      "nikic/PHP-Parser", "vlucas/phpdotenv", "twigphp/Twig",
                      "symfony/http-foundation", "doctrine/dbal",
                      "reactphp/promise", "ramsey/uuid",
                      "nette/utils", "cakephp/database"]),
    "kotlin": ("kt", ["square/okio", "square/moshi", "coil-kt/coil", "arrow-kt/arrow",
                      "Kotlin/kotlinx.coroutines", "ktorio/ktor", "Kotlin/kotlinx.serialization",
                      "cashapp/sqldelight", "square/okhttp", "detekt/detekt",
                      "pinterest/ktlint", "square/leakcanary",
                      "Kotlin/dokka", "ajalt/clikt", "cashapp/paparazzi", "JetBrains/Exposed",
                      "Kotlin/kotlinx-datetime", "cashapp/turbine"]),
    "swift": ("swift", ["Alamofire/Alamofire", "onevcat/Kingfisher",
                        "vapor/vapor", "apple/swift-argument-parser",
                        "ReactiveX/RxSwift", "SnapKit/SnapKit",
                        "pointfreeco/swift-composable-architecture", "apple/swift-nio",
                      "Moya/Moya", "groue/GRDB.swift", "Quick/Nimble",
                      "hummingbird-project/hummingbird", "apple/swift-collections", "realm/SwiftLint"]),
    "scala": ("scala", ["typelevel/cats", "zio/zio", "gatling/gatling", "http4s/http4s",
                        "com-lihaoyi/os-lib", "circe/circe", "typelevel/fs2",
                        "playframework/playframework",
                      "typelevel/cats-effect", "softwaremill/sttp", "com-lihaoyi/upickle",
                      "scalameta/scalafmt", "typelevel/skunk", "softwaremill/ox",
                      "com-lihaoyi/requests-scala", "scalaz/scalaz"]),
    "lua": ("lua", ["nvim-lua/plenary.nvim", "luarocks/luarocks", "folke/lazy.nvim",
                    "hrsh7th/nvim-cmp", "lunarmodules/Penlight",
                    "nvim-telescope/telescope.nvim", "Kong/kong", "folke/snacks.nvim",
                      "nvim-lualine/lualine.nvim", "folke/trouble.nvim", "lewis6991/gitsigns.nvim", "folke/which-key.nvim", "nvim-neo-tree/neo-tree.nvim",
                      "stevearc/oil.nvim", "stevearc/conform.nvim"]),
}


def draw(seed, only=()):
    """Per language, the repositories drawn, then the rest in the order they would replace one."""
    rng = random.Random(seed)
    twice = set() if only else set(rng.sample(sorted(POOL), 20 - len(POOL)))
    drawn = {}
    for language in only or POOL:
        repos = POOL[language][1]
        unused = [repo for repo in repos if repo not in USED]
        order = rng.sample(unused, len(unused))
        take = 2 if language in twice else 1
        drawn[language] = order[:take], order[take:]
    return drawn


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for language, (picked, reserve) in draw(sys.argv[1], sys.argv[2:]).items():
        for repo in picked:
            print(language, repo, POOL[language][0])
        print(f"# {language} reserve: {' '.join(reserve[:3])}")
