from os import PathLike
from typing import Literal, TypedDict

__version__: str

class Diagnostic(TypedDict):
    level: Literal["info", "warning"]
    code: str
    message: str

def render(
    html: str,
    *,
    base_directory: str | PathLike[str] | None = None,
    stylesheets: list[str] = ...,
    strict: bool = False,
    title: str | None = None,
) -> tuple[bytes, list[Diagnostic]]: ...
