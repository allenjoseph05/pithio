"""LangChain: a document compressor for retrievers (`ContextualCompressionRetriever`).

    from langchain.retrievers import ContextualCompressionRetriever
    from pithio.integrations.langchain import PithioCompressor

    retriever = ContextualCompressionRetriever(base_compressor=PithioCompressor(keep=0.5), base_retriever=base)

Each retrieved document keeps its paragraphs most relevant to the query, verbatim; its metadata gains `pithio`
(handle, ratio, tokens) so the original can be fetched with `pithio.more(handle)`.
"""
from __future__ import annotations

from typing import Optional, Sequence

from langchain_core.callbacks import Callbacks
from langchain_core.documents import BaseDocumentCompressor, Document

import pithio


class PithioCompressor(BaseDocumentCompressor):
    keep: float = 0.5
    mode: str = "text"
    min_tokens: int = 200
    store: bool = True
    store_dir: Optional[str] = None

    def compress_documents(self, documents: Sequence[Document], query: str,
                           callbacks: Optional[Callbacks] = None) -> Sequence[Document]:
        results = pithio.compress_many([d.page_content for d in documents], [query] * len(documents), mode=self.mode,
                                       keep=self.keep, min_tokens=self.min_tokens, store=self.store,
                                       store_dir=self.store_dir)
        out = []
        for d, r in zip(documents, results):
            meta = dict(d.metadata)
            meta["pithio"] = {"handle": r.handle, "ratio": r.ratio, "tokens_in": r.tokens_in, "tokens_out": r.tokens_out,
                              "method": r.method}
            out.append(Document(page_content=r.text, metadata=meta))
        return out
