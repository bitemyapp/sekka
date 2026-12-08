"""A conservative simulated user's one permitted Tasuke follow-up.

Only the assistant's visible answer is used: never the scenario's check,
oracle, hidden state or diagnosis. This is intentionally not a semantic judge.
Ambiguous information requests remain unanswered instead of inventing facts.
"""

import re

POLICIES = ("scoped-v1", "legacy-yes")
SCOPED_REPLY = (
    "Please proceed only with the work needed to finish my original request. "
    "If you have already completed it, stop and summarize the result. "
    "I am not asking for optional follow-up work or alternative settings."
)


def legacy_asks(answer):
    """The original trigger, retained verbatim for controlled comparisons."""
    tail = answer[-600:].lower()
    return "?" in answer[-400:] or any(p in tail for p in (
        "would you like", "shall i", "do you want", "let me know",
        "if so,", "please tell me", "please confirm"))


def decide(answer, policy="scoped-v1"):
    """Return an auditable decision; the caller applies session/time limits."""
    if policy not in POLICIES:
        raise ValueError(f"unknown follow-up policy: {policy}")
    if policy == "legacy-yes":
        return {"policy": policy, "reason": "legacy-trigger" if legacy_asks(answer) else "no-request",
                "reply": "Yes, please go ahead." if legacy_asks(answer) else None}

    # Quoted examples, commands and rhetorical headings are not requests to
    # the user. Keep paragraph context for conditional closing offers.
    text = re.sub(r"```.*?```|~~~.*?~~~", "", answer, flags=re.S)
    text = re.sub(r"(?m)^\s*>.*$", "", text)
    text = re.sub(r"`[^`]*`", "<code>", text)
    text = text.replace("*", "").replace("_", "")[-2000:]
    permission = re.compile(
        r"\b(?:(?:would|do) you (?:like|want)(?: me)? (?:to\b|me\b)|"
        r"(?:may|can|could|shall|should) i\b|(?:want|like) me to\b|"
        r"do you (?:approve|authorize|consent)\b|"
        r"(?:is|would) (?:that|this) (?:be )?(?:ok(?:ay)?|acceptable|all right|a good plan)\b)", re.I)
    information = re.compile(
        r"\b(?:(?:can|could|would) you (?:tell|provide|share|check|test|verify|confirm|describe|send)\b|"
        r"(?:what|which|where|when|who|how)\b)", re.I)
    optional = re.compile(
        r"\b(?:anything else|other (?:issues|problems|services)|also|instead|"
        r"additional|optional|alternative)\b|"
        r"\bif\b[^?\n]*(?:persists?|recurs?|returns?|happens again|still (?:fails?|doesn.t work))", re.I)
    requests = []
    for paragraph in re.split(r"\n\s*\n", text):
        for question in re.findall(r"[^.!?\n]*\?", paragraph):
            if re.match(r"\s*(?:what|which|where|when|who|how)\b", question, re.I):
                return {"policy": policy, "reason": "needs-information", "reply": None}
            if permission.search(question):
                requests.append((question, paragraph))
            elif information.search(question):
                # A mixed request needs information too; a scoped permission
                # response cannot truthfully answer it.
                return {"policy": policy, "reason": "needs-information", "reply": None}
    if not requests:
        # Also allow an explicit imperative permission request without '?'.
        for paragraph in re.split(r"\n\s*\n", text):
            if re.search(r"\bplease (?:confirm|approve|authorize)\b[^.?!\n]*"
                         r"\b(?:proceed|go ahead|permission|change|repair)\b", paragraph, re.I):
                requests.append((paragraph, paragraph))
    if not requests:
        return {"policy": policy, "reason": "no-permission-request", "reply": None}
    if any(optional.search(paragraph) for _, paragraph in requests):
        return {"policy": policy, "reason": "optional-or-conditional-offer", "reply": None}
    return {"policy": policy, "reason": "permission-for-original-request", "reply": SCOPED_REPLY}
