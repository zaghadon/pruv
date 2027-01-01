<?php

namespace App\Enums;

enum PrintStage: string
{
    case Queued = 'queued';
    case Released = 'released';
    case Printed = 'printed';
    case Dropped = 'dropped';

    public function isOpen(): bool
    {
        return in_array($this, [self::Queued, self::Released], true);
    }
}
