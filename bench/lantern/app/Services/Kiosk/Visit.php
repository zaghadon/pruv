<?php

namespace App\Services\Kiosk;

/** What the kiosk remembers between two taps. Not the model of the same name. */
final class Visit
{
    public function __construct(public readonly string $screen, public readonly array $answers = []) {}
}
