import json
from pathlib import Path
import shlex
import subprocess
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[2]


class ReleaseWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = yaml.safe_load((ROOT / '.github/workflows/release.yml').read_text())

    def test_builtin_token_can_tag_and_dispatch(self):
        job = self.workflow['jobs']['create-release']
        self.assertEqual(job['permissions']['contents'], 'write')
        self.assertEqual(job['permissions']['actions'], 'write')
        checkout = job['steps'][0]
        self.assertEqual(checkout['with']['token'], '${{ secrets.RELEASE_TOKEN || github.token }}')
        release = job['steps'][-1]
        self.assertEqual(release['env']['HAVE_RELEASE_TOKEN'], "${{ secrets.RELEASE_TOKEN != '' }}")
        self.assertIn('if [ "$HAVE_RELEASE_TOKEN" != true ]; then', release['run'])
        self.assertIn('gh workflow run "$GITHUB_WORKFLOW" --ref "$NEW"', release['run'])

    def test_tag_jobs_accept_dispatched_tag_builds(self):
        for name in (
            'docker-image-arch', 'docker-image', 'binaries', 'javauto-plugin',
            'audit-binaries', 'github-release', 'helm-chart',
        ):
            with self.subTest(job=name):
                condition = self.workflow['jobs'][name]['if']
                self.assertIn("github.ref_type == 'tag'", condition)
                self.assertNotIn("github.event_name == 'push'", condition)

    def test_upgrade_history_excludes_plugin_and_prerelease_tags(self):
        steps = self.workflow['jobs']['docker-image-arch']['steps']
        upgrade = next(step['run'] for step in steps if step.get('name') == 'upgrade a populated install from earlier releases')
        query_line = next(line for line in upgrade.splitlines() if '--jq ' in line)
        query = shlex.split(query_line.removesuffix(')'))[1]
        releases = [
            {'tagName': 'javautoorganizer-v0.2.2'},
            {'tagName': 'v0.1.3-rc.1'},
            {'tagName': 'v0.1.2'},
            {'tagName': 'chart-v0.1.1'},
            {'tagName': 'v0.1.0'},
        ]
        result = subprocess.run(
            ['jq', query], input=json.dumps(releases), text=True,
            capture_output=True, check=True,
        )
        self.assertEqual(json.loads(result.stdout), ['v0.1.2', 'v0.1.0'])
        self.assertIn('oldest=$(jq -r', upgrade)
        self.assertNotIn('--from $img:v1.0.0', upgrade)

    def test_oci_image_names_are_lowercase(self):
        arch_steps = self.workflow['jobs']['docker-image-arch']['steps']
        normalize_arch = next(step for step in arch_steps if step.get('id') == 'image-name')
        self.assertIn('${GITHUB_REPOSITORY,,}', normalize_arch['run'])
        push = next(step for step in arch_steps if step.get('id') == 'push')
        self.assertIn('steps.image-name.outputs.repository', push['with']['outputs'])
        boot = next(step for step in arch_steps if step.get('name') == 'boot the pushed image')
        self.assertEqual(boot['env']['IMAGE_REPOSITORY'], '${{ steps.image-name.outputs.repository }}')

        image_steps = self.workflow['jobs']['docker-image']['steps']
        normalize_image = next(step for step in image_steps if step.get('id') == 'image-name')
        self.assertIn('${GITHUB_REPOSITORY,,}', normalize_image['run'])
        tag = next(step for step in image_steps if step.get('name', '').startswith('tag the image'))
        self.assertEqual(tag['env']['IMAGE_REPOSITORY'], '${{ steps.image-name.outputs.repository }}')
        self.assertIn('src="ghcr.io/$IMAGE_REPOSITORY"', tag['run'])

        chart = next(step for step in self.workflow['jobs']['helm-chart']['steps'] if step.get('name') == 'package and push the chart')
        self.assertIn('repository="${GITHUB_REPOSITORY,,}"', chart['run'])
        self.assertIn('oci://ghcr.io/${repository}/charts', chart['run'])


if __name__ == '__main__':
    unittest.main()
