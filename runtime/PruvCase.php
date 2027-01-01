<?php

// The pruv runtime for PHPUnit. Written by `pruv compile`; do not edit.
//
//   PRUV_ACTORS   test users (default: pruv.actors.json in the application root)
//   PRUV_RESULTS  append one JSON line per check to this file (optional)
//
//   PRUV_ALLOW_HTTP=1  let the app call other services while it is checked
//
// Every test runs inside a database transaction that is rolled back. An
// in-memory test database is migrated and seeded first. Any other one must be
// migrated already. Test users that have `create` in the actors file are added
// when they are missing.
//
// A check ends in one of three ways. `violated` fails the test. `inconclusive`
// marks it incomplete, because a check that could not run is not a pass.

namespace Tests\Pruv;

use Illuminate\Foundation\Testing\DatabaseTransactions;
use Illuminate\Foundation\Testing\TestCase;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Hash;
use Illuminate\Support\Facades\Http;
use Illuminate\Support\Str;
use PDO;
use RuntimeException;
use Throwable;

class Inconclusive extends RuntimeException {}

class Violated extends RuntimeException {}

abstract class PruvCase extends TestCase
{
    use DatabaseTransactions;

    private const TOKEN_NAMES = ['token', 'access_token', 'accessToken', 'jwt', 'plainTextToken'];

    private const TIMESTAMPS = ['updated_at', 'last_seen_at', 'last_used_at'];

    /** @var array{path: string, identifier: string, password: string, fields?: array<string, mixed>}|null */
    protected ?array $login = null;

    protected ?string $userModel = null;

    /** An in-memory database lives as long as its connection, so the tests share one. */
    private static ?PDO $memory = null;

    /** @var array<string, array<string, mixed>> */
    private array $sessions = [];

    private string $guard = '';

    protected function setUp(): void
    {
        parent::setUp();
        $this->guard = $this->app['auth']->getDefaultDriver();
        if (getenv('PRUV_ALLOW_HTTP') !== '1' && method_exists(Http::getFacadeRoot(), 'preventStrayRequests')) {
            Http::preventStrayRequests();
        }
    }

    // Runs before the transaction of DatabaseTransactions opens.
    protected function refreshApplication(): void
    {
        parent::refreshApplication();
        $connection = DB::connection();
        if ($connection->getDriverName() !== 'sqlite' || ! str_contains((string) $connection->getDatabaseName(), ':memory:')) {
            return;
        }
        if (self::$memory !== null) {
            $connection->setPdo(self::$memory)->setReadPdo(self::$memory);

            return;
        }
        $this->artisan('migrate', ['--force' => true])->run();
        if (class_exists('Database\\Seeders\\DatabaseSeeder')) {
            $this->artisan('db:seed', ['--force' => true])->run();
        }
        self::$memory = $connection->getPdo();
    }

    /** @param array{id: string, steps: list<array<string, mixed>>} $check */
    protected function check(array $check): void
    {
        $started = microtime(true);
        $trace = [];
        $outcome = 'held';
        $reason = '';
        try {
            $this->runSteps($check['steps'], $trace);
        } catch (Violated $e) {
            [$outcome, $reason] = ['violated', $e->getMessage()];
        } catch (Inconclusive $e) {
            [$outcome, $reason] = ['inconclusive', $e->getMessage()];
        } catch (Throwable $e) {
            [$outcome, $reason] = ['inconclusive', 'the check itself failed: '.$e->getMessage()];
        }
        if ($file = getenv('PRUV_RESULTS')) {
            $line = ['id' => $check['id'], 'outcome' => $outcome, 'reason' => $reason, 'ms' => (int) ((microtime(true) - $started) * 1000), 'trace' => $trace];
            file_put_contents($file, json_encode($line, JSON_UNESCAPED_SLASHES | JSON_INVALID_UTF8_SUBSTITUTE)."\n", FILE_APPEND);
        }
        if ($outcome === 'inconclusive') {
            $this->markTestIncomplete($reason);
        }
        $this->assertSame('held', $outcome, $reason);
    }

    private function runSteps(array $steps, array &$trace): void
    {
        $kept = ['run' => bin2hex(random_bytes(6)), 'uuid' => (string) Str::uuid()];
        // Set when an attack was answered in a way that does not settle the matter.
        $doubt = '';
        foreach ($steps as $step) {
            [$method, $path] = explode(' ', $this->render($step['send'], $kept), 2);
            $answer = $this->send($method, $path, $this->render($step['headers'] ?? [], $kept), $this->render($step['json'] ?? null, $kept), $this->signIn($step['as'], $step['session'] ?? false));
            $trace[] = ['phase' => $step['phase'], 'does' => $step['does'], 'as' => $step['as'], 'request' => "{$method} {$path}", 'status' => (string) $answer['status'], 'body' => mb_substr($answer['text'], 0, 300)];

            if ($problem = $this->judge($step, $answer, $kept)) {
                [$settled, $text] = $problem;
                $text = "{$step['does']} ({$method} {$path}): {$text}";
                if ($step['phase'] === 'setup') {
                    throw new Inconclusive("setup failed. {$text}");
                }
                if ($step['phase'] === 'control') {
                    throw new Inconclusive("the legitimate request did not work, so the refusal proves nothing. {$text}");
                }
                if ($settled) {
                    throw new Violated($doubt === '' ? $text : str_replace(', but no change was seen', '', $doubt).". Then {$text}");
                }
                $doubt = $doubt ?: $text;
            }
            if (isset($step['keep'])) {
                $found = $this->pick($step, $answer, $kept);
                if (! isset($found['id'])) {
                    throw new Inconclusive("{$step['does']} ({$method} {$path}): the answer holds no record with an id");
                }
                $kept[$step['keep']] = $found;
            }
            if (isset($step['keep_count'])) {
                $kept[$step['keep_count']] = $this->counted($step, $answer, $kept);
            }
        }
        if ($doubt !== '') {
            throw new Inconclusive($doubt);
        }
    }

    /** @return array{bool, string}|null Null when the expectation holds. True means the law is broken for certain. */
    private function judge(array $step, array $answer, array $kept): ?array
    {
        $status = $answer['status'];
        $body = $answer['body'];
        $good = $status >= 200 && $status < 300;
        $refusal = $status >= 400 && $status < 500 && ! in_array($status, [401, 419, 429], true);
        $expect = $this->render($step['expect'], $kept);
        // A web page that did what it was asked often answers with a redirect. A refusal would have been a 4xx,
        // because every request asks for JSON.
        $sentOn = $status >= 300 && $status < 400 && ! preg_match('~/(login|log-in|sign-?in)\b~', $answer['location']);
        if ($sentOn && $step['phase'] === 'control' && ($step['session'] ?? false) && in_array($expect['is'], ['ok', 'not-empty'], true)) {
            return null;
        }
        $bad = $good ? null : [false, "answered {$status} ".mb_substr($answer['text'], 0, 160)];

        switch ($expect['is']) {
            case 'anything':
                return null;
            case 'answered':
                return $good || $refusal ? null : [false, "answered {$status}, which is neither a refusal nor a success"];
            case 'ok':
                return $bad;
            case 'refused':
                if ($refusal) {
                    return null;
                }
                if ($good && $expect['accepting_is_enough']) {
                    return [true, "was accepted with {$status}"];
                }

                return [false, $good ? "was accepted with {$status}, but no change was seen" : "answered {$status}, which is neither a refusal nor a success"];
            case 'refused-or-empty':
                if ($refusal || ($good && $this->hasNothing($body))) {
                    return null;
                }
                if (! $good) {
                    return [false, "answered {$status}, which is neither a refusal nor a success"];
                }
                if (! isset($expect['id']) || $this->same($this->record($body)['id'] ?? null, $expect['id'])) {
                    return [true, "got the record, with {$status}"];
                }

                return [false, "answered {$status} with something other than the record"];
            case 'not-empty':
                return $bad ?? ($this->hasNothing($body) ? [false, 'the answer is empty'] : null);
            case 'rows-have':
                return $bad ?? ($this->hasRow($body, $expect['id']) ? null : [false, "the list does not show record {$expect['id']}; it may be paged"]);
            case 'rows-lack':
                if ($refusal) {
                    return null;
                }

                return $bad ?? ($this->hasRow($body, $expect['id']) ? [true, "the list shows record {$expect['id']} of the other tenant"] : null);
            case 'same-as':
                if ($status === 404) {
                    return [true, 'the record is gone'];
                }
                if ($bad) {
                    return $bad;
                }
                $found = $this->pick($step, $answer, $kept);
                if ($found === null) {
                    return [true, 'the record is gone'];
                }
                $changed = $this->differences($kept[$expect['kept']], $found);

                return $changed === [] ? null : [true, 'the record changed: '.implode(', ', $changed)];
            case 'field':
                $got = $this->pick($step, $answer, $kept)[$expect['name']] ?? null;

                return $bad ?? ($this->same($got, $expect['value']) ? null : [false, "{$expect['name']} is ".json_encode($got).', wanted '.json_encode($expect['value'])]);
            case 'same-record':
                if ($refusal) {
                    return null;
                }
                $id = $this->record($body)['id'] ?? null;
                if (! $good || $id === null) {
                    return [false, "answered {$status} without a record"];
                }
                $made = $kept[$expect['kept']]['id'];

                return $this->same($id, $made) ? null : [true, "made a second record, {$id} after {$made}"];
            case 'other-record':
                $id = $this->record($body)['id'] ?? null;

                return $bad ?? ($id !== null && ! $this->same($id, $kept[$expect['kept']]['id']) ? null : [false, 'the answer names no new record, so a duplicate could not be told apart']);
            case 'count':
                if ($bad) {
                    return $bad;
                }
                $more = $this->counted($step, $answer, $kept) - $kept[$expect['base']];
                if ($more === $expect['plus']) {
                    return null;
                }

                return [$more > $expect['plus'], "{$more} new record".($more === 1 ? '' : 's').", expected {$expect['plus']}"];
        }

        return [false, "unknown expectation {$expect['is']}"];
    }

    // ------------------------------------------------------------------ answers

    private function snakeKeys(mixed $value): mixed
    {
        if (! is_array($value) || array_is_list($value)) {
            return $value;
        }

        return array_combine(array_map(fn ($k) => Str::snake((string) $k), array_keys($value)), array_values($value));
    }

    /** The record in an answer, whether bare or wrapped ({data: {...}}, {invoice: {...}}). */
    private function record(mixed $body): ?array
    {
        if (! is_array($body) || array_is_list($body)) {
            return null;
        }
        if (isset($body['id'])) {
            return $this->snakeKeys($body);
        }
        foreach ([$body['data'] ?? null, ...array_values($body)] as $inner) {
            if (is_array($inner) && isset($inner['id'])) {
                return $this->snakeKeys($inner);
            }
        }

        return null;
    }

    private function rows(mixed $body): array
    {
        if (! is_array($body)) {
            return [];
        }
        if (array_is_list($body)) {
            return array_map($this->snakeKeys(...), $body);
        }
        foreach ([$body['data'] ?? null, ...array_values($body)] as $inner) {
            if (is_array($inner) && array_is_list($inner)) {
                return array_map($this->snakeKeys(...), $inner);
            }
        }

        return isset($body['data']) ? $this->rows($body['data']) : [];
    }

    private function hasRow(mixed $body, mixed $id): bool
    {
        return array_filter($this->rows($body), fn ($r) => $this->same($r['id'] ?? null, $id)) !== [];
    }

    private function pick(array $step, array $answer, array $kept): ?array
    {
        if (! isset($step['pick'])) {
            return $this->record($answer['body']);
        }
        $rows = $this->rows($answer['body']);
        if ($step['pick'] === 'first') {
            return $rows[0] ?? null;
        }
        $id = $this->render($step['pick'], $kept);

        return array_values(array_filter($rows, fn ($r) => $this->same($r['id'] ?? null, $id)))[0] ?? null;
    }

    private function counted(array $step, array $answer, array $kept): int
    {
        $only = $this->render($step['only_rows'] ?? [], $kept);

        return count(array_filter($this->rows($answer['body']), function ($row) use ($only) {
            foreach ($only as $key => $value) {
                if (! $this->same($row[$key] ?? null, $value)) {
                    return false;
                }
            }

            return true;
        }));
    }

    private function hasNothing(mixed $body): bool
    {
        if ($body === null || $body === '' || $body === []) {
            return true;
        }

        return is_array($body) && array_key_exists('data', $body) && $this->hasNothing($body['data']);
    }

    private function differences(array $before, array $after): array
    {
        $changed = [];
        foreach (array_unique([...array_keys($before), ...array_keys($after)]) as $key) {
            [$old, $new] = [json_encode($before[$key] ?? null), json_encode($after[$key] ?? null)];
            if ($old !== $new && ! in_array($key, self::TIMESTAMPS, true)) {
                $changed[] = "{$key} {$old} -> {$new}";
            }
        }

        return $changed;
    }

    /** Ids arrive as numbers in one place and strings in another. */
    private function same(mixed $a, mixed $b): bool
    {
        return is_scalar($a) && is_scalar($b) && (string) $a === (string) $b;
    }

    // ------------------------------------------------------------------ requests

    /** Replaces {{name.field}}. A string that is one placeholder keeps the value's own type. */
    private function render(mixed $value, array $kept): mixed
    {
        if (is_array($value)) {
            return array_map(fn ($v) => $this->render($v, $kept), $value);
        }
        if (! is_string($value)) {
            return $value;
        }
        if (preg_match('/^\{\{([\w.]+)\}\}$/', $value, $whole)) {
            return $this->lookup($kept, $whole[1]);
        }

        return preg_replace_callback('/\{\{([\w.]+)\}\}/', fn ($m) => (string) $this->lookup($kept, $m[1]), $value);
    }

    private function lookup(array $kept, string $name): mixed
    {
        return data_get($kept, $name) ?? throw new Inconclusive("an earlier answer has no {$name}");
    }

    private function send(string $method, string $path, array $headers, mixed $json, array $session): array
    {
        // Laravel remembers the signed-in user and the last guard between requests of one test. A server does not.
        $this->app['auth']->forgetGuards();
        $this->app['auth']->setDefaultDriver($this->guard);
        $this->flushHeaders();
        if (isset($session['user'])) {
            $this->actingAs($session['user']);
            $session = [];
        }
        $response = $this->json($method, $path, $json ?? [], [...$session, ...$headers]);
        $text = (string) $response->getContent();
        $body = $text === '' ? null : (json_decode($text, true) ?? $text);
        // A server error says nothing to the outside. The exception behind it does.
        if ($response->getStatusCode() >= 500 && $response->exception !== null) {
            $text = class_basename($response->exception).': '.$response->exception->getMessage();
        }

        return ['status' => $response->getStatusCode(), 'text' => $text, 'body' => $body, 'location' => (string) $response->headers->get('Location')];
    }

    private function signIn(string $alias, bool $bySession): array
    {
        $session = $this->sessions[$alias] ??= $this->openSession($alias);
        if ($bySession && isset($session['Authorization'])) {
            return $this->sessions["{$alias} on the web"] ??= ['user' => $this->userBehind($alias, Str::after($session['Authorization'], ' '))];
        }

        return $session;
    }

    /** The user a token belongs to, for routes that ask for a web session instead. */
    private function userBehind(string $alias, string $token): object
    {
        $tokens = 'Laravel\\Sanctum\\PersonalAccessToken';
        $user = class_exists($tokens) ? $tokens::findToken($token)?->tokenable : null;
        if ($user === null && $this->userModel !== null) {
            $table = (new $this->userModel)->getTable();
            foreach (array_intersect(['email', 'username', 'phone', 'login'], DB::getSchemaBuilder()->getColumnListing($table)) as $column) {
                $user ??= $this->userModel::query()->where($column, $this->actor($alias)['identifier'])->first();
            }
        }

        return $user ?? throw new Inconclusive("{$alias} signed in with a token, and this route asks for a web session");
    }

    /** @return array<string, mixed> */
    private function actor(string $alias): array
    {
        $file = getenv('PRUV_ACTORS') ?: base_path('pruv.actors.json');
        $actors = json_decode((string) file_get_contents($file), true)['actors'] ?? [];

        return array_values(array_filter($actors, fn ($a) => $a['alias'] === $alias))[0] ?? throw new Inconclusive("the actors file has no {$alias}");
    }

    private function openSession(string $alias): array
    {
        $actor = $this->actor($alias);
        if ($this->login === null) {
            throw new Inconclusive('the binding names no sign-in route');
        }
        $this->addUser($actor);
        $answer = $this->send('POST', $this->login['path'], [], [
            ...($this->login['fields'] ?? []),
            $this->login['identifier'] => $actor['identifier'],
            $this->login['password'] => $actor['password'],
        ], []);
        if ($answer['status'] >= 400) {
            $why = isset($actor['create']) ? mb_substr($answer['text'], 0, 160) : 'Is the test database migrated, and does it hold this user? A `create` in the actors file adds them';
            throw new Inconclusive("{$alias} could not sign in: {$answer['status']}. {$why}");
        }
        foreach ([$answer['body'], $answer['body']['data'] ?? null] as $place) {
            foreach (self::TOKEN_NAMES as $name) {
                if (is_array($place) && is_string($place[$name] ?? null)) {
                    return ['Authorization' => 'Bearer '.$place[$name]];
                }
            }
        }
        // A session login: the guard now holds the user.
        if ($user = $this->app['auth']->user()) {
            return ['user' => $user];
        }
        throw new Inconclusive("{$alias} signed in, but the answer holds no token and no session was opened: ".mb_substr($answer['text'], 0, 160));
    }

    /** Adds a test user from the `create` attributes in the actors file, unless they exist. */
    private function addUser(array $actor): void
    {
        $model = $this->userModel;
        $known = $actor['create'] ?? null;
        if ($known === null || $model === null) {
            return;
        }
        $table = (new $model)->getTable();
        $unique = array_filter($known, fn ($v) => $v === $actor['identifier']) ?: $known;
        if (DB::table($table)->where($unique)->exists()) {
            return;
        }
        $given = [...$known, 'password' => Hash::make($actor['password'])];
        try {
            $hasFactory = method_exists($model, 'factory') && class_exists(\Illuminate\Database\Eloquent\Factories\Factory::resolveFactoryName($model));
            $hasFactory ? $model::factory()->create($given) : (new $model)->forceFill($given)->save();
        } catch (Throwable $e) {
            throw new Inconclusive("{$actor['alias']} could not be added: ".$e->getMessage());
        }
    }
}
