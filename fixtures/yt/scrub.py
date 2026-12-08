#!/usr/bin/env python3
"""Shrink and scrub a raw Innertube WEB response into a fixture.

usage: python3 -I fixtures/yt/scrub.py <raw.json> <out.json> [max list length]

Removes visitor ids, tracking and logging data, every googlevideo URL (signed), the query
string of every i.ytimg.com URL (signed `sqp`/`rs`), and replaces continuation tokens with
TOKEN_n. Fails if an IPv4 address or a known secret marker survives.
"""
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
counter = [0]


def scrub_str(k, s):
    if k in TOKEN_KEYS:
        counter[0] += 1
        return f'TOKEN_{counter[0]}'
    if 'googlevideo.com' in s:
        return 'https://example.invalid/scrubbed'
    if 'ytimg.com' in s and '?' in s:
        return s.split('?', 1)[0]
    return s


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


def main():
    src, dst = sys.argv[1], sys.argv[2]
    limit = int(sys.argv[3]) if len(sys.argv) > 3 else 8
    v = walk(json.load(open(src)), None, limit)
    s = json.dumps(v, ensure_ascii=False, indent=1)
    for bad in ('googlevideo', 'sqp=', 'visitorData', 'VISITOR_INFO'):
        assert bad not in s, f'{bad} survived scrubbing'
    ip = re.search(r'(?<![\d.])(?:\d{1,3}\.){3}\d{1,3}(?![\d.])', s)
    assert not ip, f'IPv4-like value survived: {ip.group(0)}'
    open(dst, 'w').write(s + '\n')
    print(dst, len(s), 'bytes')


main()
