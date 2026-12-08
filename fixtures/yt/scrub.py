#!/usr/bin/env python3
"""Shrink and scrub a raw Innertube WEB response into a fixture.

usage: python3 -I fixtures/yt/scrub.py <raw.json> <out.json> [max list length]

Removes visitor ids, tracking and logging data, every googlevideo URL (signed), the query
string of every URL except a watch link (signed `sqp`/`rs`, session ids), and replaces
continuation tokens with TOKEN_n. Fails closed if an IPv4 or IPv6 address, a known secret
marker or a base64-like run of 100+ characters outside the known opaque-parameter keys
survives.
"""
import ipaddress
import json
import re
import sys

DROP = {
    'trackingParams', 'clickTrackingParams', 'visitorData', 'responseContext', 'topbar',
    'microformat', 'playerOverlays', 'engagementPanels', 'loggingDirectives', 'loggingContext',
    'commandMetadata', 'webCommandMetadata', 'accessibility', 'accessibilityData', 'menu',
    'menuOnTap', 'menuButton', 'watchEndpointSupportedOnesieConfig', 'inlinePlayerData',
    'playerParams', 'adSignalsInfo', 'serviceTrackingParams', 'loggingContext', 'onVisible',
    'rendererContext', 'unifiedSharePanelRenderer', 'thumbnailHoverOverlayToggleActionsViewModel',
    'lottieData', 'styleRuns', 'attachmentRuns', 'colorMap', 'headerRuns', 'sheetViewModel',
    'desktopTopbarRenderer', 'searchHeaderRenderer', 'ownerBadges', 'showMoreCommand',
    'showLessCommand', 'animatedThumbnail', 'richThumbnail', 'inlinePlaybackEndpoint',
    'expandableMetadata', 'searchVideoResultEntityKey', 'serializedShareEntity',
}
TOKEN_KEYS = {'token', 'continuation'}
# Long opaque values that are page state (tab selectors, shelf sequences), not user data.
OPAQUE_KEYS = {'params', 'sequenceParams', 'continueAction'}
counter = [0]
# Public image URLs (avatars have long ids in the path).
IMAGE_URL = re.compile(r'(?:https?:)?//(?:i\.ytimg\.com|yt3\.ggpht\.com|yt3\.googleusercontent\.com)/')
LONG_RUN = re.compile(r'[A-Za-z0-9+/_=%-]{100,}')
IPV4 = re.compile(r'(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?![\d.])')
IPV6_CANDIDATE = re.compile(r'[0-9A-Fa-f:.]{3,}')


def scrub_str(k, s):
    if k in TOKEN_KEYS:
        counter[0] += 1
        return f'TOKEN_{counter[0]}'
    if 'googlevideo.com' in s:
        return 'https://example.invalid/scrubbed'
    if re.match(r'(?:https?:)?//', s) and not re.match(r'(?:https?:)?//(?:www\.)?youtube\.com/watch\?', s):
        return re.split(r'[?#]', s, maxsplit=1)[0]
    return s


def has_ipv6(s):
    for m in IPV6_CANDIDATE.finditer(s):
        if m.group(0).count(':') < 2:
            continue
        try:
            ipaddress.IPv6Address(m.group(0).strip('.'))
            return True
        except ValueError:
            pass
    return False


def long_runs(o, k=None):
    """Yield (key, 20-char head) of long base64-like strings outside OPAQUE_KEYS."""
    if isinstance(o, dict):
        for key, v in o.items():
            yield from long_runs(v, key)
    elif isinstance(o, list):
        for x in o:
            yield from long_runs(x, k)
    elif isinstance(o, str) and k not in OPAQUE_KEYS and not IMAGE_URL.match(o) and LONG_RUN.search(o):
        yield k, o[:20]


def walk(o, k=None, limit=8):
    if isinstance(o, dict):
        out = {}
        for key, v in o.items():
            if key in DROP:
                continue
            if key == 'frameworkUpdates':
                muts = v.get('entityBatchUpdate', {}).get('mutations', [])
                keep = [m for m in muts if 'commentEntityPayload' in m.get('payload', {})]
                if keep:
                    out[key] = {'entityBatchUpdate': {'mutations': walk(keep, key, limit)}}
                continue
            out[key] = walk(v, key, limit)
        return out
    if isinstance(o, list):
        keep = o[:limit]
        # A list's last item is often its next-page continuation: keep it when truncating.
        if len(o) > limit and isinstance(o[-1], dict) and 'continuationItemRenderer' in o[-1]:
            keep = keep + [o[-1]]
        return [walk(x, k, limit) for x in keep]
    if isinstance(o, str):
        return scrub_str(k, o)
    return o


def fail(msg):
    sys.exit(f'scrub failed: {msg}')


def main():
    src, dst = sys.argv[1], sys.argv[2]
    limit = int(sys.argv[3]) if len(sys.argv) > 3 else 8
    with open(src, encoding='utf-8') as f:
        v = walk(json.load(f), None, limit)
    s = json.dumps(v, ensure_ascii=False, indent=1)
    for bad in ('googlevideo', 'sqp=', 'visitorData', 'VISITOR_INFO'):
        if bad in s:
            fail(f'{bad} survived scrubbing')
    ip = IPV4.search(s)
    if ip:
        fail(f'IPv4-like value survived: {ip.group(0)}')
    if has_ipv6(s):
        fail('IPv6-like value survived')
    for key, head in long_runs(v):
        fail(f'long base64-like value under {key!r} survived: {head}...')
    with open(dst, 'w', encoding='utf-8') as f:
        f.write(s + '\n')
    print(dst, len(s), 'bytes')


if __name__ == '__main__':
    main()
