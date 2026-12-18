def plural(n: int, noun: str) -> str:
    """"1 note", "3 notes": a count with its noun."""
    return f"1 {noun}" if n == 1 else f"{n} {noun}s"
