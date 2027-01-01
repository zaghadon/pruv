<?php

namespace App\Enums;

enum WorkOrderState: string
{
    case Draft = 'draft';
    case Active = 'active';
    case Done = 'done';
    case Void = 'void';
}
