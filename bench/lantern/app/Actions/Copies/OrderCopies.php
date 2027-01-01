<?php

namespace App\Actions\Copies;

use App\Enums\PaperSize;
use App\Models\CopyJob;
use App\Models\User;

class OrderCopies
{
    public function __construct(private readonly QueueCopies $queue) {}

    public function handle(User $member, int $pages, PaperSize $paper): CopyJob
    {
        return $this->queue->handle($member, $pages, $paper);
    }
}
