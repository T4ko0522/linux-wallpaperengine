#!/usr/bin/env python3
"""Refresh the upstream issue inventory without replacing manual assessments."""

import argparse
import hashlib
import json
import subprocess
from datetime import datetime, timezone
from pathlib import Path

REPOSITORY = 'Almamu/linux-wallpaperengine'
ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SCOPE = 'Open upstream issues selected for the rewrite or awaiting assessment.'


def merge_issues(inventory, issues, comments):
    previous = {
        item['number']: item
        for section in ('issues', 'excluded_issues', 'closed_issues', 'unavailable_issues')
        for item in inventory.get(section, [])
    }
    comments_by_issue = {}
    comment_ids = set()
    for comment in comments:
        if comment['id'] in comment_ids:
            raise ValueError(f'Duplicate comment {comment["id"]}')
        comment_ids.add(comment['id'])
        number = int(comment['issue_url'].rsplit('/', 1)[1])
        comments_by_issue.setdefault(number, []).append(comment)
    result = []
    seen = set()
    for issue in issues:
        if 'pull_request' in issue:
            continue
        number = issue['number']
        if number in seen:
            raise ValueError(f'Duplicate issue {number}')
        seen.add(number)
        discussion = sorted(comments_by_issue.get(number, []), key=lambda item: item['id'])
        if len(discussion) != issue['comments']:
            raise ValueError(f'Issue {number}: expected {issue["comments"]} comments, got {len(discussion)}; retry the snapshot')
        # Only review-relevant fields participate, not counters or API metadata.
        review_source = {
            'title': issue['title'], 'body': issue['body'], 'state': issue['state'],
            'labels': sorted(label['name'] for label in issue['labels']),
            'comments': [(item['id'], item['body']) for item in discussion],
        }
        digest = hashlib.sha256(json.dumps(review_source, sort_keys=True, ensure_ascii=False).encode()).hexdigest()
        item = dict(previous.get(number, {
            'number': number, 'assessment': 'pending', 'phase': None,
            'acceptance': None, 'evidence': [],
        }))
        item.update(
            title=issue['title'], url=issue['html_url'], upstream_state=issue['state'].upper(),
            updated_at=issue['updated_at'], labels=review_source['labels'],
            source_sha256=digest, comment_count=len(discussion),
            needs_review=item.get('needs_review', False) or item.get('source_sha256') != digest,
            present_in_snapshot=True,
        )
        result.append(item)
    for number in previous.keys() - seen:
        # An absent item may be transferred or inaccessible; retain its work.
        result.append(dict(previous[number], present_in_snapshot=False, needs_review=True))
    result.sort(key=lambda item: item['number'])
    open_issues = []
    excluded_issues = []
    closed_issues = []
    unavailable_issues = []
    for item in result:
        if item['upstream_state'] == 'CLOSED':
            closed_issues.append(item)
        elif not item['present_in_snapshot']:
            unavailable_issues.append(item)
        elif item['upstream_state'] == 'OPEN':
            if item.get('selection', {}).get('status') == 'excluded':
                excluded_issues.append(item)
            else:
                open_issues.append(item)
    return dict(
        inventory,
        scope=inventory.get('scope', DEFAULT_SCOPE),
        issues=open_issues,
        excluded_issues=excluded_issues,
        closed_issues=closed_issues,
        unavailable_issues=unavailable_issues,
    )


def fetch_pages(endpoint):
    result = subprocess.run(['gh', 'api', endpoint, '--paginate', '--slurp'], check=True, capture_output=True, text=True)
    return [item for page in json.loads(result.stdout) for item in page]


def write_json(path, data):
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')
    temporary.replace(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inventory', type=Path, default=ROOT / 'docs/REWRITE_ISSUES.json')
    parser.add_argument('--cache', type=Path, default=ROOT / '.cache/rewrite')
    parser.add_argument('--offline', action='store_true', help='Use the cached REST pages')
    args = parser.parse_args()
    args.cache.mkdir(parents=True, exist_ok=True)
    snapshot_path = args.cache / 'snapshot.json'
    if args.offline:
        snapshot = json.loads(snapshot_path.read_text())
    else:
        snapshot = {
            'repository': REPOSITORY,
            'issues': fetch_pages(f'repos/{REPOSITORY}/issues?state=all&per_page=100'),
            'comments': fetch_pages(f'repos/{REPOSITORY}/issues/comments?per_page=100'),
            'fetched_at': datetime.now(timezone.utc).isoformat(),
        }
    if snapshot['repository'] != REPOSITORY:
        raise ValueError('Snapshot repository does not match the inventory source')
    inventory = json.loads(args.inventory.read_text())
    merged = merge_issues(inventory, snapshot['issues'], snapshot['comments'])
    merged['snapshot_date'] = datetime.fromisoformat(snapshot['fetched_at']).date().isoformat()
    merged['source_fetched_at'] = snapshot['fetched_at']
    if not args.offline:
        write_json(snapshot_path, snapshot)
    write_json(args.inventory, merged)
    print(f'{len(merged["issues"])} open issues selected or awaiting assessment; '
          f'{len(merged["excluded_issues"])} open issues excluded; {len(merged["closed_issues"])} closed issues; '
          f'{len(merged["unavailable_issues"])} unavailable issues need confirmation; full source snapshot in {snapshot_path}')



if __name__ == '__main__':
    main()
