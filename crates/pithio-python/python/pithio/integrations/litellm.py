"""LiteLLM proxy: shortens tool results in each request before it reaches the model.

config.yaml:
    guardrails:
      - guardrail_name: pithio
        litellm_params:
          guardrail: pithio.integrations.litellm.PithioGuardrail
          mode: pre_call
          default_on: true

Tool results (OpenAI `role: tool`, Anthropic `tool_result`) are shortened with pithio's methods for their kind
(JSON, logs, test runs, web pages ...), the tool call that produced each as its query; nothing else in the request
is touched. On any error the request passes unchanged. What was done is added to the request's metadata
(`pithio`: results shortened, tokens before and after).
"""
from __future__ import annotations

from typing import Any, Optional

from litellm.integrations.custom_guardrail import CustomGuardrail

import pithio


class PithioGuardrail(CustomGuardrail):
    def __init__(self, keep: float = 0.5, min_tokens: int = 300, store: bool = True,
                 store_dir: Optional[str] = None, **kwargs: Any):
        self.keep, self.min_tokens, self.store, self.store_dir = keep, min_tokens, store, store_dir
        super().__init__(**kwargs)

    async def async_pre_call_hook(self, user_api_key_dict: Any, cache: Any, data: dict, call_type: Any):
        messages = data.get("messages")
        if not isinstance(messages, list):
            return data
        try:
            new, done = pithio.compress_messages(messages, keep=self.keep, min_tokens=self.min_tokens, store=self.store,
                                                 store_dir=self.store_dir)
        except Exception:                                        # never break a request
            return data
        if done:
            data["messages"] = new
            meta = data.setdefault("metadata", {}) if isinstance(data.get("metadata", {}), dict) else {}
            meta["pithio"] = {"shortened": len(done), "tokens_in": sum(r.tokens_in for r in done),
                              "tokens_out": sum(r.tokens_out for r in done)}
        return data
