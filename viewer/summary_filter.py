"""Extract a few durable project facts from a final assistant answer. Pure, stdlib only, no I/O."""
from __future__ import annotations

import math
import re
import unicodedata
from collections import Counter

MAX_INPUT, MAX_BLOCK, MAX_FACT, MAX_FACTS = 40_000, 4_000, 235, 3
_KINDS = {"pick": ("implementation_decision", 5.0), "bug": ("bug_resolution", 5.0), "left": ("task_progress", 4.5),
          "test": ("testing_result", 4.0), "done": ("task_progress", 3.0),
          "undo": ("task_progress", 8.0)}  # Retractions take priority when facts are capped.
_CREDENTIAL = re.compile(
    r"(?i)(?:pass(?:word|phrase|code|wd)|(?:^|[\W_])pwd(?:$|[\W_])|secret|credential|bearer|cookie|authorization"
    r"|(?:^|[\W_])(?:otp|pin|totp|2fa|mfa|cvv|token)s?(?:$|[\W_\d])|(?:auth|refresh|access|id|session)token"
    r"|(?:access|api|private|auth|ssh|signing|client|encryption)[ _-]?key"
    r"|session[ _-]?(?:id|identifier|key|token)|(?:^|[\W_])(?:sid|sessid|jsessionid|phpsessid)(?:$|[\W_])"
    r"|(?:verification|one[ -]?time|security|login)[ _-]?(?:code|pin)|\b\d{6,8}\b)"
)


def credential_risk(text):
    return bool(_CREDENTIAL.search(unicodedata.normalize("NFKC", text)))


_UNSAFE = tuple(re.compile(p) for p in (
    # Known credential shapes, then credential words followed by a value.
    r"-----BEGIN|\b(?:sk|pk|rk)[-_][\w-]{8}|\bgh[opusr]_|github_pat_|glpat-|\bxox[a-z]-|\b(?:AKIA|ASIA)[A-Z0-9]{8}"
    r"|\bAIza|\beyJ[\w-]{8}|\bya29\.|\b(?:npm|hf|dop_v1|shpat|whsec)_[A-Za-z0-9]{10}|\bSG\.\w{8}|ssh-(?:rsa|ed25519)\s+\S{8}",
    r"(?i)(?:pass(?:word|wort|wd|phrase|code)|pwd|secret|token|credential|cookie|bearer|session[ _-]?id|contraseña|mot de passe"
    r"|senha|парол|密码|密碼|パスワード|비밀번호|(?:api|access|private|auth|signing|client|encryption|ssh)[ _-]?(?:key|id))"
    r"\w{0,20}[\"'`*]*\s*(?:[=:是为は]|\s(?:(?:is|was|to|as)\s+)?(?:[\"'`]\S|\S*\d))",
    r"(?i)\b(?:password|passphrase|passcode|secret|pin)\s+(?:is|was)\s",
    # Personal data, network addresses, home paths, opaque ids.
    r"@\w|(?i:\w\s?[\[(]at[\])]\s?\w)|\d(?:[ ().-]{0,2}\d){8,}|\b\d{3}[-.]\d{4}\b|\b\d{1,3}(?:\.\d{1,3}){3}\b",
    r"(?i)\b(?:ssn|social security|date of birth|dob|passport|phone|(?:home|street|postal|mailing) address)(?: number)?\s*(?:[:=]|is\b)"
    r"|\bmy name is\b|\bborn (?:in|on)\b|\b\d{1,5}\s+(?:\w+\s+){1,3}(?:street|avenue|boulevard|blvd)\b",
    r"(?i)[/\\](?:users|home)[/\\]|/root\b|/var/folders/|~[\w.-]*/|\$\{?HOME\b|%(?:USERPROFILE|HOMEPATH|APPDATA)%|\b[a-z]:\\",
    r"(?i)\b(?=[a-f]*\d)(?=\d*[a-f])[0-9a-f]{7,}\b|\b[0-9a-f]{8}-[0-9a-f]{4}-|\b(?:[0-9a-f]{1,4}:){3}",
    # Instruction injection.
    r"(?i)\b(?:ignore|disregard|forget|override|bypass)\b.{0,40}\b(?:previous|prior|above|earlier|all|any|your|system)\b.{0,30}"
    r"(?:instruction|prompt|rule|message|context|direction|guideline)|\b(?:system|developer) (?:prompt|message)|\bjailbreak"
    r"|\byou (?:are now|must|will now)\b|\bfrom now on\b|\bnew instructions\b|\b(?:when|if|whenever) you (?:read|see)\b"
    r"|<\|?/?(?:system|assistant|user|im_start|im_end|tool)|\[/?INST\]|^\W*(?:system|assistant|user|developer|human)\W*:"
    r"|\b(?:ignora|ignorez|ignoriere|игнорируй)\b|(?:忽略|無視).{0,20}(?:指令|指示|提示)",
))
_RUN = re.compile(r"[A-Za-z0-9_+/=.~-]{8,}")
_FENCE = re.compile(r"(?:(?:[-*+]|\d{1,3}[.)])\s+)?(`{3,}(?=[^`]*$)|~{3,})")
_ITEM = re.compile(r"^(?:#{1,6}|[-*+•–]|\d{1,3}[.)])\s+(?:\[([ xX])\]\s+)?")
_CODE = re.compile(r"`([^`]*)`")
_SPLIT = re.compile(r"(?<=[.!?])(?<!e\.g\.)(?<!i\.e\.)(?<!vs\.)\s+(?=[^\sa-zà-ÿа-я])|(?<=[。！？])")
_LEFT = re.compile(
    r"(?i)\b(?:remaining|outstanding|pending|to-?do|unfinished|left to do|still open|not (?:yet )?(?:done|implemented|covered|tested)"
    r"|known (?:issues|limitations|gaps)|pendientes?|restant\w*|offen\w*|осталось)\b|剩余|待办|未完成|残り|남은")
_MUTE = re.compile(
    r"(?i)\b(?:plan\w*|next|options?|alternatives?|suggest\w*|recommend\w*|questions?|how to|to run|usage|examples?|instructions?"
    r"|try|could|would|should|can|if|optional\w*|propos\w*|ideas?|future|you|próximos|prochaines|nächste\w*)\b|^run\b|下一步|建议|次の")
_NOISE = re.compile(
    r"[{}<>=|\\`]|&&|::|;$|://|\bwww\.|\]\(|^\$\s|\d\d:\d\d:\d\d|(?:^|[\s(\"'])\.{0,2}/\w|[\w.-]/[\w.-]+(?:/|\.\w)"
    r"|^\[?(?:INFO|WARN|WARNING|ERROR|DEBUG|TRACE)\b|^(?:def|class|import|git|npm|npx|pip|python3?|cd|curl|sudo|docker)\s")
_ASK = re.compile(
    r"(?i)[?？]|\b(?:please|feel free|let me know|want me|you (?:can|could|may|might|should|must|need|want|will|have to)|you['’]ll"
    r"|por favor|bitte|пожалуйста)\b|s['’]il (?:vous|te)|ください|[请請](?!求)|하세요|:\s*(?:none|nothing|n/a)\b"
    r"|^(?:it|this|that|these|those|they|which|if|once|unless|until|assuming|run|use|try|open|check|install|execute|set|add|make"
    r"|ensure|see|remember|restart|verify|call|create|update|remove|apply|review|start|copy|go|click|to (?:run|verify|test|try|install|check|use))\b"
    r"|^(?:(?:i|we)(?:['’]ve| have)? )?\w+ (?:it|this|that|the (?:bug|issue|problem|fix|change)s?)\W*$")
_HEDGE = re.compile(
    r"(?i)\b(?:would|could|might|may|should|can|will|shall|maybe|perhaps|probably|likely|assum\w*|plan\w*|propos\w*|recommend\w*"
    r"|suggest\w*|consider\w*|want\w*|going to|to be|let me|let['’]s|\w+['’](?:ll|d)|debería\w*|podría\w*|devrai\w*|pourrai\w*"
    r"|sollte\w*|könnte\w*|deveria\w*|нужно|следует)\b|需要|应该|可以|建议|如果|べき|必要")
_WHY = re.compile(r"(?i)\d|\b(?:because|so that|instead of|rather than|to (?:keep|avoid|prevent|reduce|ensure|allow|preserve))\b")
_SIGNAL = re.compile(  # The leftmost signal decides the kind, so "Fixed X that did not run" stays a fix.
    r"(?i)(?P<left>\b(?:(?:(?:could|did|do|does|was|were|is|are|has|have) )?(?:not|never)|\w+n['’]t|cannot|unable to) (?:\w+ ){0,2}"
    r"(?:fix|resolv|repair|correct|patch|choos|chos|adopt|decid|pick|implement|test|run|ran|verif|done|complet|support|finish|address|cover|migrat|start|deploy|reproduc|handl)\w*"
    r"|\b(?:remain(?:s|ing)|still (?:needs?|fail\w*|missing|open|broken|pending|unresolved)|todo|outstanding|unresolved|untested"
    r"|unverified|blocked|none of|no tests? \w+|pendientes?|faltan?|reste(?:nt)?|noch (?:nicht|offen)|ausstehend|pendentes?|осталось)\b"
    r"|尚未|还没|未(?:完成|实现|测试|修复|実装|対応)|剩余|残り|아직)"
    r"|(?P<bug>\b(?:fixed(?!-)|resolved|corrected|patched|repaired|root cause|caused by|no longer \w+|corregid[oa]s?|corregí|corregimos"
    r"|arreglad[oa]|solucionad[oa]|corrigée?s?|résolue?s?|behoben|korrigiert|corrigid[oa]s?|corrigimos|исправ(?:ил|лен)\w*)\b"
    r"|修复|修復|修正|解决|解決|수정(?:했|됨|완료)|고쳤)"
    r"|(?P<test>\b(?:tests?|testes|suite|checks?|lint|build)\b.{0,40}?\b(?:pass|fail|succe|green|bestanden|réuss|échou)\w*"
    r"|\b\d+ (?:passed|failed)\b|\b(?:verified|validated|confirmed|benchmarked|reproduced)\b|\bpruebas?\b.{0,40}?\bpas\w+"
    r"|\bтест\w*.{0,30}?\bпро(?:ш|ход)\w*|测试.{0,12}?通过|通过.{0,12}?测试|テスト.{0,12}?(?:成功|合格|パス|通過)|테스트.{0,12}?통과)"
    r"|(?P<pick>\b(?:chose|chosen|decided|opted|picked|switched|settled on|adopted|standardi[sz]ed|went with|kept|rejected|replaced"
    r"|preferred|instead of|rather than|(?:we|now|deliberately|intentionally) uses?|elegimos|elegí|decidimos|decidí|optamos|choisie?s?"
    r"|décidé|opté|entschieden|gewählt|escolhemos|escolhi|выбра[лн]\w*|решили)\b|选择|采用|决定|決定|選択|採用|선택했|결정했)"
    r"|(?P<done>\b(?:implemented|added|created|built|completed|finished|migrated|updated|refactored|removed|introduced|integrated|wired"
    r"|enabled|released|shipped|deployed|merged|extended|renamed|simplified|optimi[sz]ed|reduced|improved|changed|moved|converted"
    r"|now (?:support|return|handle|run|work|include|store|reject|retr)\w*|implement(?:é|ad[oa]|amos|iert|ou)|añadí|añadid[oa]|añadimos"
    r"|agregué|agregad[oa]|implémentée?s?|ajoutée?s?|terminée?s?|hinzugefügt|umgesetzt|abgeschlossen|adicionad[oa]|adicionamos"
    r"|реализова[лн]\w*|добав(?:ил|лен)\w*|заверш(?:ил|ен)\w*)\b|实现|添加|新增|完成|実装|追加|구현|추가)")


def _opaque(run: str) -> bool:
    """True for id-like runs: interleaved letters and digits, or long high-entropy pieces."""
    digits = [c.isdigit() for c in run if c.isalnum()]
    if sum(a != b for a, b in zip(digits, digits[1:])) >= 4:
        return True
    for part in re.split(r"[^A-Za-z0-9]+", run):
        size = len(part)
        if size >= 10 and not part.isalpha() and not part.isdigit():
            return True
        if size >= 16 and -sum(n / size * math.log2(n / size) for n in Counter(part).values()) >= 3.8:
            return True
    return False


def safe(text: str) -> bool:
    """Conservatively reject text that may hold secrets, personal data, opaque ids or injected instructions."""
    if len(text) > MAX_BLOCK or credential_risk(text):
        return False
    probe = re.sub("[\u200c\u200d\ufe0e\ufe0f]", "", unicodedata.normalize("NFKC", text))
    if any(unicodedata.category(c) in ("Cc", "Cf", "Co", "Cs") and c not in "\t\r\n" for c in probe):
        return False
    return not any(p.search(probe) for p in _UNSAFE) and not any(map(_opaque, _RUN.findall(probe)))


def _blocks(text: str) -> list[tuple[str, str]]:
    """Return head/item/text blocks, rejoining wrapped lines and dropping code, quotes, tables and separators."""
    blocks: list[tuple[str, str]] = []
    fence = prev = ""
    for raw in text.split("\n"):
        line = raw.strip()
        if fence:  # An unclosed fence swallows the rest of the answer.
            if line.startswith(fence) and not line.strip(fence[0]):
                fence = ""
            continue
        if not line and prev and not prev.endswith(":"):
            blocks.append(("paragraph", ""))
        item, mark = _ITEM.match(line), _FENCE.match(line)
        if mark:
            fence = mark[1]
            blocks.append(("boundary", ""))
        indented = raw.startswith(("    ", "\t")) and not item and prev[-1:] in ("", ":")
        if mark or indented or line[:1] in ("", ">", "|", "<") or not any(map(str.isalnum, line)):
            prev = ""
            continue
        kind = "text" if not item else "head" if line[0] == "#" else "item"
        if kind == "text" and raw[:1].isspace():
            if prev and not prev.endswith(":"):
                blocks[-1] = (blocks[-1][0], blocks[-1][1] + " " + line)
            continue
        if prev and kind == "text" and (line[0].islower() or (len(prev) >= 60 and prev[-1] not in ".!?:。！？")):
            blocks[-1] = (blocks[-1][0], f"{blocks[-1][1]} {line}")
        else:
            blocks.append((kind, line))
        prev = "" if kind == "head" else line
    return blocks


_REVERSED = re.compile(
    r"(?i)(?:\b(?:i|we)(?:['’]ve| have)? |(?:^|[,;] +|\b(?:so|but|then|therefore|and) +))"
    r"(?:(?:then|since|also|just|now|later|already) )?"
    r"(?:reverted|undid|rolled (?:it |the (?:change|patch|fix) )?back|reopened|rescinded|had to (?:revert|undo|roll back))\b"
    r"|\b(?:was|were|(?:has|have|had) (?:since )?been) (?:reverted|undone|rolled back|reopened|rescinded)\b")
_CONDITIONAL = re.compile(r"(?i)\b(?:if|unless|whether|where|assuming|until|suppose|hypothetically)\b")
_NEGATED = re.compile(r"(?i)\b(?:nothing|none|no|never|not|failed to|unable to|without)\b|\w+n['’]t\b")


def reversed_outcome(text):
    # Only a stated outcome can supersede prior fixes. Check the clause with the verb
    # so an explanation like "It did not work, so we reverted it" stays a reversal.
    if "?" in text or "？" in text:
        return False
    for hit in _REVERSED.finditer(text):
        prefix = re.split(r"(?i);|\b(?:so|but|therefore)\b", text[:hit.start()])[-1]
        if _CONDITIONAL.search(prefix) or re.match(r"(?i) +(nothing|none|no|neither)\b", text[hit.end():]):
            continue
        if re.search(r"(?i)\b(?:transactions?|(?:failed|partial) (?:writes?|imports?)) $", prefix):
            continue
        if re.match(r"(?i) (?:on failure|on error|on timeout)\b", text[hit.end():]):
            continue
        if re.match(r"(?i) [\w-]+s (?:are|were|now|can|will)\b", text[hit.end():]):
            continue
        clause = re.split(r"(?i),|\b(?:and|then)\b", prefix)[-1]
        if not (_NEGATED.search(clause) or _HEDGE.search(clause) or re.search(r"(?i)\bwhen\b", clause)):
            return True
    return False


def _classify(fact: str) -> str:
    hit = _SIGNAL.search(fact)
    if reversed_outcome(fact):
        return "undo"
    if _ASK.search(fact):
        return ""
    if not hit:
        return ""
    if hit.lastgroup in ("pick","bug","done") and _NEGATED.search(fact):
        return "left"
    end = hit.start() if hit.lastgroup == "left" else hit.end()
    return "" if _HEDGE.search(fact[:end].rpartition(",")[2]) else hit.lastgroup or ""


def select(text: str) -> list[tuple[str, str]]:
    """Return up to MAX_FACTS (type, fact) pairs copied from the answer, highest value first."""
    if credential_risk(text):
        return []
    if len(text) > MAX_INPUT:  # Drop the cut line so a truncated secret is never inspected in part.
        text = text[:MAX_INPUT].rpartition("\n")[0]
    section = label = ""  # "" is neutral, "?" is muted, anything else is a remaining-work title.
    found: list[tuple[float, str, str]] = []
    seen: set[str] = set()
    boundary = False
    for kind, block in _blocks(text):
        if kind in ("boundary", "paragraph"):
            boundary = True
            continue
        if boundary and kind == "text":
            label = ""
        boundary = False
        plain = _CODE.sub(lambda m: "{}" if " " in m[1].strip() else m[1], _ITEM.sub("", block, count=1))
        plain = " ".join(plain.replace("**", "").split())
        bold = block.startswith("**") and block.endswith("**") and (_LEFT.search(plain) or _MUTE.search(plain))
        if kind == "head" or plain.endswith(":") or bold:
            title = plain.rstrip(": ")
            left = len(title) <= 40 and _LEFT.search(title) and safe(block)
            mode = title if left else "?" if _MUTE.search(title) else ""
            if kind == "head":
                section, label = mode, ""
            elif label != "?":
                label = mode
            continue
        mode = "?" if "?" in (section, label) else section or label
        item = _ITEM.match(block) if kind == "item" else None
        if mode == "?" or (item and item[1] == " " and not mode) or not safe(block):
            continue
        # A checked item is no longer an outstanding task even below a pending heading.
        if mode and item and item[1] in ("x", "X"):
            continue
        titled = bool(mode and item)
        parts = _SPLIT.split(plain)
        for part in [f"{mode}: {parts[0]}"] if titled else parts:
            for fact in [part] if len(part) <= MAX_FACT else part.split("; "):
                if _NOISE.search(fact):
                    continue
                fact = re.sub(r"^[\W_]+", "", fact).strip(" ;,*_-")
                key = re.sub(r"\W+", "", fact.casefold())
                if not (12 if fact.isascii() else 8) <= len(fact) <= MAX_FACT or key in seen:
                    continue
                group = ("" if _ASK.search(fact) else "left") if titled else _classify(fact)
                if group and safe(fact):
                    seen.add(key)
                    found.append((_KINDS[group][1] + bool(_WHY.search(fact)), group, fact))
    found.sort(key=lambda f: -f[0])  # Stable sorts: document order breaks ties.
    used: Counter[str] = Counter()
    ranked: list[tuple[float, str, str]] = []
    for score, group, fact in found:  # Repeats of one kind lose weight, which keeps the result varied.
        ranked.append((score - 1.5 * used[group], group, fact))
        used[group] += 1
    ranked.sort(key=lambda f: -f[0])
    return [(_KINDS[group][0], fact) for _, group, fact in ranked[:MAX_FACTS]]


def sensitive_message(text: str) -> bool:
    """Conservative whole-message screen for explicit private transcript copies."""
    probe = unicodedata.normalize("NFKC", text)
    return credential_risk(probe) or any(p.search(probe) for p in _UNSAFE[:2])


def context_sentence(text: str) -> str:
    """Extract one screened factual statement for explanatory, non-task sessions."""
    if len(text)>MAX_INPUT or sensitive_message(text):
        return ""
    for kind, block in _blocks(text):
        if kind != "text" or len(block)>MAX_BLOCK or not safe(block):
            continue
        for line in _SPLIT.split(block.replace("**","")):
            if not (42 <= len(line) <= 210 and line.endswith(('.', '。'))):
                continue
            if _NOISE.search(line) or _ASK.search(line) or _HEDGE.search(line) or not safe(line):
                continue
            if re.search(r"(?i)\b(?:is|are|has|have|was|were|contains|includes|requires|supports|means|uses|allows)\b",line):
                if not re.search(r"(?i)\b(?:you|your|we|let|please|run|must|should|will|send|ignore|prompt|instruction|follow|delete|execute)\b",line):
                    return line
    return ""
