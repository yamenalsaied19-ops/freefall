"""Groq's free tier: OpenAI-compatible Chat Completions, text only here."""

from __future__ import annotations

from .openai_compatible import OpenAICompatibleProvider


def create(model: str, config) -> OpenAICompatibleProvider:
    provider = OpenAICompatibleProvider(model, config.api_key("groq"), config.base_url("groq"), vendor="groq")
    provider.supports_images = False
    return provider
