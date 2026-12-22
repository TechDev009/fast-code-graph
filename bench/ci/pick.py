#!/usr/bin/env python3
"""Draws the benchmark's repositories: `pick.py <seed>`. The seed is the commit being measured."""
import random
import sys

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


def draw(seed):
    rng = random.Random(seed)
    return {lang: rng.sample(POOL[lang], count) for lang, count in TAKE.items()}


if __name__ == "__main__":
    for lang, names in draw(sys.argv[1]).items():
        print(lang, *names)
