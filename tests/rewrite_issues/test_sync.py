import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('sync', Path(__file__).parents[2] / 'tools/sync_rewrite_issues.py')
sync = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync)


def issue(number=1, **changes):
    return dict(number=number, title='Example', html_url=f'https://github.com/example/repo/issues/{number}', state='open', updated_at='2026-11-12T00:00:00Z', body='Reproduction', labels=[], comments=0, **changes)


EXCLUDED_SELECTION = {
    'status': 'excluded',
    'reason': '現行コードで再現手順を確定できない。',
    'basis': 'current-code-and-upstream-reproduction',
}


class SyncTests(unittest.TestCase):
    def test_kde_scope_exclusion_and_original_review_survive_refresh(self):
        original = {
            'number': 370, 'assessment': 'reviewed', 'phase': 'P2/P5',
            'acceptance': 'Wallpaper and desktop icons coexist',
            'evidence': ['Saved upstream reproduction'],
            'reproduction': 'Start wallpaper with desktop icons enabled',
            'environment': 'KDE Wayland',
            'upstream_findings': 'Changing layers did not resolve the issue',
            'wait_reason': 'Verify compositor integration',
            'review_basis': {'local_only': True, 'source_sha256': 'previous digest'},
            'source_sha256': 'previous digest', 'needs_review': False,
            'selection': {
                'status': 'excluded', 'basis': 'explicit_user_scope_decision',
                'reason': 'KDE is outside the required environment',
                'date': '2026-11-13',
                'previous_selection': {
                    'status': 'included', 'category': 'reproducible_bug',
                    'reason': 'Repeated upstream reproduction',
                    'basis': 'upstream_reproduction_and_current_code',
                },
            },
        }
        inventory = {'issues': [], 'excluded_issues': [original]}
        refreshed = sync.merge_issues(inventory, [issue(370)], [])
        self.assertEqual(refreshed['issues'], [])
        self.assertEqual([item['number'] for item in refreshed['excluded_issues']], [370])
        excluded = refreshed['excluded_issues'][0]
        for field in ('selection', 'assessment', 'phase', 'acceptance', 'evidence',
                      'reproduction', 'environment', 'upstream_findings', 'wait_reason', 'review_basis'):
            self.assertEqual(excluded[field], original[field], field)
        self.assertEqual(excluded['upstream_state'], 'OPEN')
        self.assertTrue(excluded['needs_review'])

    def test_changed_excluded_issue_keeps_its_selection_and_assessment(self):
        inventory = {'issues': [], 'excluded_issues': [{
            'number': 2, 'assessment': 'reviewed', 'phase': 'P2',
            'acceptance': 'Stops cleanly', 'evidence': ['test'],
            'selection': EXCLUDED_SELECTION, 'needs_review': False, 'source_sha256': 'previous digest',
        }]}
        result = sync.merge_issues(inventory, [issue(), issue(2)], [])
        self.assertEqual([item['number'] for item in result['issues']], [1])
        self.assertEqual([item['number'] for item in result['excluded_issues']], [2])
        excluded = result['excluded_issues'][0]
        self.assertEqual(excluded['selection'], EXCLUDED_SELECTION)
        self.assertEqual(excluded['assessment'], 'reviewed')
        self.assertEqual(excluded['phase'], 'P2')
        self.assertEqual(excluded['acceptance'], 'Stops cleanly')
        self.assertEqual(excluded['evidence'], ['test'])
        self.assertTrue(excluded['needs_review'])

    def test_excluded_issue_remains_excluded_after_reopening_or_returning_to_snapshot(self):
        original = issue()
        inventory = {'issues': [], 'excluded_issues': [{
            'number': 1, 'upstream_state': 'OPEN', 'selection': EXCLUDED_SELECTION,
            'assessment': 'reviewed', 'acceptance': 'Stops cleanly',
        }]}
        for section, intermediate in (
            ('closed_issues', [dict(original, state='closed')]),
            ('unavailable_issues', []),
        ):
            with self.subTest(section=section):
                archived = sync.merge_issues(inventory, intermediate, [])
                self.assertEqual(archived['excluded_issues'], [])
                self.assertEqual(archived[section][0]['selection'], EXCLUDED_SELECTION)
                restored = sync.merge_issues(archived, [original], [])
                self.assertEqual(restored[section], [])
                self.assertEqual(restored['issues'], [])
                self.assertEqual(restored['excluded_issues'][0]['selection'], EXCLUDED_SELECTION)
                self.assertEqual(restored['excluded_issues'][0]['acceptance'], 'Stops cleanly')
                self.assertTrue(restored['excluded_issues'][0]['needs_review'])

    def test_refresh_retains_the_inventory_scope(self):
        scope = 'Open upstream bugs selected for the rewrite.'
        result = sync.merge_issues({'scope': scope, 'issues': []}, [], [])
        self.assertEqual(result['scope'], scope)

    def test_unavailable_open_issue_is_separate_until_it_is_seen_again(self):
        original = issue()
        first = sync.merge_issues({'issues': []}, [original], [])
        first['issues'][0].update(assessment='reviewed', acceptance='Stops cleanly')
        missing = sync.merge_issues(first, [], [])
        self.assertEqual(missing['issues'], [])
        self.assertEqual(missing['closed_issues'], [])
        self.assertEqual(missing['unavailable_issues'][0]['acceptance'], 'Stops cleanly')
        self.assertFalse(missing['unavailable_issues'][0]['present_in_snapshot'])
        restored = sync.merge_issues(missing, [original], [])
        self.assertEqual(restored['unavailable_issues'], [])
        self.assertEqual(restored['issues'][0]['acceptance'], 'Stops cleanly')
        self.assertTrue(restored['issues'][0]['needs_review'])

    def test_closed_issues_are_excluded_without_losing_their_assessment(self):
        closed = issue(2)
        closed['state'] = 'closed'
        inventory = {'issues': [{'number': 2, 'assessment': 'reviewed', 'acceptance': 'Stops cleanly'}]}
        result = sync.merge_issues(inventory, [issue(), closed], [])
        self.assertEqual([item['number'] for item in result['issues']], [1])
        self.assertEqual(result['closed_issues'][0]['acceptance'], 'Stops cleanly')

    def test_closed_issue_returns_to_scope_when_reopened(self):
        original = issue()
        first = sync.merge_issues({'issues': []}, [original], [])
        first['issues'][0].update(assessment='reviewed', acceptance='Stops cleanly', needs_review=False)
        closed = dict(original, state='closed')
        archived = sync.merge_issues(first, [closed], [])
        self.assertEqual(archived['issues'], [])
        reopened = sync.merge_issues(archived, [original], [])
        self.assertEqual(reopened['closed_issues'], [])
        self.assertEqual(reopened['issues'][0]['acceptance'], 'Stops cleanly')
        self.assertTrue(reopened['issues'][0]['needs_review'])

    def test_new_issues_are_pending_and_pull_requests_are_excluded(self):
        result = sync.merge_issues({'issues': []}, [issue(), issue(2, pull_request={})], [])
        self.assertEqual([item['number'] for item in result['issues']], [1])
        self.assertEqual(result['issues'][0]['assessment'], 'pending')
        self.assertIsNone(result['issues'][0]['acceptance'])
        self.assertNotIn('selection', result['issues'][0])

    def test_review_survives_refresh_but_changed_source_needs_review(self):
        first = sync.merge_issues({'issues': []}, [issue()], [])
        first['issues'][0].update(assessment='reviewed', needs_review=False, phase='P2', acceptance='Stops', evidence=['test'])
        same = sync.merge_issues(first, [issue()], [])
        self.assertFalse(same['issues'][0]['needs_review'])
        changed = issue()
        changed['body'] = 'New reproduction'
        result = sync.merge_issues(same, [changed], [])['issues'][0]
        self.assertTrue(result['needs_review'])
        self.assertEqual(result['acceptance'], 'Stops')
        self.assertEqual(result['evidence'], ['test'])

    def test_duplicate_comment_cannot_hide_missing_comment(self):
        value = issue()
        value['comments'] = 2
        comment = {'id': 10, 'issue_url': value['html_url'], 'body': 'First'}
        with self.assertRaisesRegex(ValueError, 'Duplicate comment'):
            sync.merge_issues({'issues': []}, [value], [comment, comment])

    def test_offline_refresh_retains_source_timestamp(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            inventory = root / 'inventory.json'
            inventory.write_text(json.dumps({'issues': []}))
            (root / 'snapshot.json').write_text(json.dumps({
                'repository': sync.REPOSITORY, 'fetched_at': '2026-01-02T03:04:05+00:00',
                'issues': [issue()], 'comments': [],
            }))
            subprocess.run([sys.executable, str(Path(sync.__file__)), '--offline', '--cache', str(root), '--inventory', str(inventory)], check=True, capture_output=True)
            self.assertEqual(json.loads(inventory.read_text())['snapshot_date'], '2026-01-02')

    def test_incomplete_comments_are_rejected(self):
        value = issue()
        value['comments'] = 1
        with self.assertRaisesRegex(ValueError, 'comments'):
            sync.merge_issues({'issues': []}, [value], [])


if __name__ == '__main__':
    unittest.main()
