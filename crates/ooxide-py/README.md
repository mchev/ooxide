# ooxide for Python

```python
import ooxide

docx, diagnostics = ooxide.render(html, stylesheets=[css], strict=False)
```

`render` returns the DOCX bytes and the diagnostics, each a dict with `level`, `code` and
`message`; in strict mode a document that cannot be represented faithfully raises
`ValueError`. Nothing is fetched over the network; with `base_directory`, files are read
only inside it.
