"""Private test roots shared with the engine's native recovery checks."""
from pathlib import Path
import sys

# On Windows tempfile's OWNER RIGHTS grant is rejected on a store ancestor.
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
try:
    from workload import scratch
    from windows_probes import access
finally:
    sys.path.pop(0)
