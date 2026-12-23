#!/usr/bin/env python3
"""Prints the benchmark's repositories, drawn at random with commit hashes as seeds."""
import random

# Widely used projects in the three languages the answer key reads. Repositories that fcg was
# developed against are left out.
POOL = {
    "rust": ["actix-web", "axum", "hyper", "ratatui", "regex-automata", "reqwest", "rustls", "syn",
             "tonic", "tracing-subscriber"],
    "python": ["aiohttp", "celery", "click", "django", "fastapi", "flask", "httpx", "marshmallow",
               "pydantic", "scrapy"],
    "typescript": ["TanStack/query", "colinhacks/zod", "drizzle-team/drizzle-orm", "honojs/hono",
                   "nestjs/nest", "reduxjs/redux-toolkit", "trpc/trpc", "vitest-dev/vitest",
                   "vuejs/core", "withastro/astro"],
}
TAKE = {"rust": 2, "python": 2, "typescript": 1}
# The first draw was seeded with this commit.
FIRST_SEED = "65537914a0621717c285f031b49b2812e8171a2e"

# A repository whose result led to a fix in fcg is no longer unseen, so it is swapped for a new
# draw, seeded with the fix's commit: the newcomer cannot be known while the fix is written.
REPLACED = [("rust", "actix-web", "c220a2cbfea5a10ee19fc13c3fd9287c9b0a40ae")]


def draw(seed):
    rng = random.Random(seed)
    return {lang: rng.sample(POOL[lang], count) for lang, count in TAKE.items()}


def current():
    drawn = draw(FIRST_SEED)
    retired = set()
    for lang, name, seed in REPLACED:
        retired.add(name)
        fresh = [r for r in POOL[lang] if r not in drawn[lang] and r not in retired]
        drawn[lang][drawn[lang].index(name)] = random.Random(seed).choice(fresh)
    return drawn


if __name__ == "__main__":
    for lang, names in current().items():
        print(lang, *names)
