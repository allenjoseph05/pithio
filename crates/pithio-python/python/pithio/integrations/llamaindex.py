"""LlamaIndex: a node postprocessor for query engines.

    from pithio.integrations.llamaindex import PithioNodePostprocessor

    engine = index.as_query_engine(node_postprocessors=[PithioNodePostprocessor(keep=0.5)])

Each retrieved node keeps its paragraphs most relevant to the query, verbatim; its metadata gains `pithio_handle` and
`pithio_ratio` so the original can be fetched with `pithio.more(handle)`. Without a query, nodes pass unchanged.
"""
from __future__ import annotations

from typing import List, Optional

from llama_index.core.postprocessor.types import BaseNodePostprocessor
from llama_index.core.schema import NodeWithScore, QueryBundle

import pithio


class PithioNodePostprocessor(BaseNodePostprocessor):
    keep: float = 0.5
    mode: str = "text"
    min_tokens: int = 200
    store: bool = True
    store_dir: Optional[str] = None

    @classmethod
    def class_name(cls) -> str:
        return "PithioNodePostprocessor"

    def _postprocess_nodes(self, nodes: List[NodeWithScore],
                           query_bundle: Optional[QueryBundle] = None) -> List[NodeWithScore]:
        if query_bundle is None or not query_bundle.query_str:
            return nodes
        texts = [n.node.get_content() for n in nodes]
        results = pithio.compress_many(texts, [query_bundle.query_str] * len(nodes), mode=self.mode, keep=self.keep,
                                       min_tokens=self.min_tokens, store=self.store, store_dir=self.store_dir)
        out = []
        for n, r in zip(nodes, results):
            if not r.changed:
                out.append(n)
                continue
            node = n.node.model_copy()
            node.set_content(r.text)
            node.metadata = {**node.metadata, "pithio_handle": r.handle, "pithio_ratio": round(r.ratio, 2)}
            out.append(NodeWithScore(node=node, score=n.score))
        return out
