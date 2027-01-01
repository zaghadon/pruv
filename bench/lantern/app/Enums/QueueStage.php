<?php

namespace App\Enums;

enum QueueStage: string
{
    case Waiting = 'waiting';
    case Collected = 'collected';
    case Lapsed = 'lapsed';
    case Withdrawn = 'withdrawn';
}
